// Runs the detectors (`relago_collect::detectors::ALL`) over the journal and
// forwards their events to the agent over D-Bus (RFC 0001 §11 Phase 1;
// P1-10). The D-Bus interface and `Modal` are the old ones, until the app
// replaces the agent.
use std::collections::BTreeMap;

use anyhow::{bail, Context};
use relago_collect::fingerprint::fingerprint;
use relago_collect::runner::live::{runner, LiveSource, Start};
use relago_collect::runner::{current_boot_id, follow, Followed, Ticks};
use relago_collect::summary::{legacy_modal, summary};
use relago_proto::{Details, Modal, ProblemId, Severity, Subject};
use relago_store::micro::{micro_report, report_id, SendMode, SystemInfo};
use relago_store::policy::{Decision, Policy, PolicyConfig, Why};
use relago_store::{
    Boot, Caller, DetectorState, Ignore, IgnoreEntry, JsonStore, Limits, Problem, ProblemState,
    ProblemStore, Recorded,
};
use tokio::sync::{mpsc, oneshot};
use utils::bus::Bus;
use utils::config::CONFIG;
use zbus::message::Header;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface};

// A request from a D-Bus client, answered by the main loop, which owns the
// store; `caller` is who asked.
pub enum Request {
    // The caller's problems still waiting for a session (P2-7).
    Pending {
        caller: Caller,
        reply: oneshot::Sender<Vec<Modal>>,
    },
    // A session has shown this problem's notification.
    Delivered {
        caller: Caller,
        fingerprint: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Ignore {
        caller: Caller,
        entry: IgnoreEntry,
        reply: oneshot::Sender<Result<bool, String>>,
    },
    Unignore {
        caller: Caller,
        entry: IgnoreEntry,
        reply: oneshot::Sender<Result<bool, String>>,
    },
    ListIgnores {
        caller: Caller,
        reply: oneshot::Sender<Vec<IgnoreEntry>>,
    },
}

pub struct CrashQueue {
    requests: mpsc::UnboundedSender<Request>,
}

impl CrashQueue {
    async fn ask<T>(&self, request: impl FnOnce(oneshot::Sender<T>) -> Request) -> fdo::Result<T> {
        let (reply, answer) = oneshot::channel();
        self.requests
            .send(request(reply))
            .map_err(|_closed| fdo::Error::Failed("the daemon is stopping".to_owned()))?;
        answer
            .await
            .map_err(|_dropped| fdo::Error::Failed("the daemon did not answer".to_owned()))
    }
}

async fn caller(header: &Header<'_>, conn: &zbus::Connection) -> fdo::Result<Caller> {
    let sender = header
        .sender()
        .ok_or_else(|| fdo::Error::Failed("the message has no sender".to_owned()))?;
    let uid = fdo::DBusProxy::new(conn)
        .await?
        .get_connection_unix_user(BusName::from(sender.to_owned()))
        .await?;
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let group = std::fs::read_to_string("/etc/group").unwrap_or_default();
    Ok(Caller::from_accounts(uid, &passwd, &group))
}

fn ignore_entry(
    kind: &str,
    value: String,
    everyone: bool,
    caller: Caller,
) -> fdo::Result<IgnoreEntry> {
    let what = match kind {
        "fingerprint" => Ignore::Fingerprint(value),
        "package" => Ignore::Package(value),
        "unit" => Ignore::Unit(value),
        other => {
            return Err(fdo::Error::InvalidArgs(format!(
                "{other}: expected fingerprint, package or unit"
            )))
        }
    };
    Ok(IgnoreEntry {
        what,
        uid: (!everyone).then_some(caller.uid),
    })
}

#[interface(name = "org.relago.DaemonService")]
impl CrashQueue {
    #[zbus(signal)]
    async fn crash_detected(signal_emitter: &SignalEmitter<'_>, modal: Modal) -> zbus::Result<()>;

    async fn pending_notifications(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<Vec<Modal>> {
        let caller = caller(&header, conn).await?;
        self.ask(|reply| Request::Pending { caller, reply }).await
    }

    async fn mark_delivered(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        fingerprint: String,
    ) -> fdo::Result<()> {
        let caller = caller(&header, conn).await?;
        self.ask(|reply| Request::Delivered {
            caller,
            fingerprint,
            reply,
        })
        .await?
        .map_err(fdo::Error::AccessDenied)
    }

    async fn ignore(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        kind: String,
        value: String,
        everyone: bool,
    ) -> fdo::Result<bool> {
        let caller = caller(&header, conn).await?;
        let entry = ignore_entry(&kind, value, everyone, caller)?;
        self.ask(|reply| Request::Ignore {
            caller,
            entry,
            reply,
        })
        .await?
        .map_err(fdo::Error::AccessDenied)
    }

    async fn unignore(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        kind: String,
        value: String,
        everyone: bool,
    ) -> fdo::Result<bool> {
        let caller = caller(&header, conn).await?;
        let entry = ignore_entry(&kind, value, everyone, caller)?;
        self.ask(|reply| Request::Unignore {
            caller,
            entry,
            reply,
        })
        .await?
        .map_err(fdo::Error::AccessDenied)
    }

    async fn list_ignores(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<Vec<(String, String, bool)>> {
        let caller = caller(&header, conn).await?;
        let entries = self
            .ask(|reply| Request::ListIgnores { caller, reply })
            .await?;
        Ok(entries
            .into_iter()
            .map(|entry| {
                let (kind, value) = match entry.what {
                    Ignore::Fingerprint(value) => ("fingerprint", value),
                    Ignore::Package(value) => ("package", value),
                    Ignore::Unit(value) => ("unit", value),
                };
                (kind.to_owned(), value, entry.uid.is_none())
            })
            .collect())
    }
}

pub fn detect(
    start: &Start,
    saved: &BTreeMap<String, DetectorState>,
    on: impl FnMut(Followed),
) -> anyhow::Result<()> {
    let boot_id = current_boot_id()?;
    let mut runner = runner(&boot_id);
    for (id, version) in runner.state_versions() {
        match saved.get(&id) {
            Some(state) if state.schema == version => {
                runner.restore(&id, state.state.clone());
            }
            // Until detectors have upgrade functions (store-plan S9).
            Some(state) => println!(
                "relago: dropping {id}'s saved state: schema {} is not {version}",
                state.schema
            ),
            None => {}
        }
    }
    let mut source = LiveSource::open(&runner, start, &boot_id)?;
    println!(
        "relago: following the journal with {} from {}",
        runner.ids().join(", "),
        match start {
            Start::Tail => "its end".to_owned(),
            Start::Boot => "the start of this boot".to_owned(),
            Start::Cursor(cursor) => format!("where it stopped ({cursor})"),
        }
    );
    let ticks = match start {
        Start::Tail | Start::Cursor(_) => Ticks::Live,
        Start::Boot => Ticks::WhenIdle,
    };
    follow(&mut source, &mut runner, ticks, on)
}

#[allow(clippy::too_many_lines)]
pub async fn run() -> anyhow::Result<()> {
    // SIGHUP reloads the ignore list (`ignores.json`); handled in the loop.
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .context("installing the SIGHUP handler")?;

    let (requests, mut asked) = mpsc::unbounded_channel();
    let queue_for_dbus = CrashQueue { requests };

    let bus = Bus::from_env()?;
    let builder = match bus {
        Bus::System => zbus::connection::Builder::system()?,
        Bus::Session => zbus::connection::Builder::session()?,
    };
    let conn = builder
        .name("org.relago.DaemonService")?
        .serve_at("/org/relago/DaemonService", queue_for_dbus)?
        .build()
        .await?;

    let emitter = SignalEmitter::new(&conn, "/org/relago/DaemonService")?;
    println!("relago: serving org.relago.DaemonService on the {bus} bus");

    let data_dir = CONFIG.get().data_dir.clone();
    let auto_send = CONFIG.get().auto_send;
    let (mut store, notes) = JsonStore::open(&data_dir, Limits::default(), now_usec())
        .with_context(|| format!("could not open the store in {}", data_dir.display()))?;
    for note in &notes {
        println!("relago: store: {note}");
    }
    let secret = store.state().secret();
    println!(
        "relago: store in {} with {} problems; automatic sending {}",
        data_dir.display(),
        store.problems().count(),
        if auto_send { "on" } else { "off" }
    );

    let start = store
        .state()
        .journal_cursor
        .clone()
        .map_or(Start::Tail, Start::Cursor);
    let saved = store.state().detectors.clone();

    let boot_id = current_boot_id()?;
    let new_boot = store
        .state()
        .boots
        .last()
        .is_none_or(|boot| boot.boot_id != boot_id);
    if new_boot {
        let boots = &mut store.state_mut().boots;
        boots.push(Boot {
            boot_id,
            started_at: now_usec(),
            kernel: None,
            system_hash: None,
            nixos_version: None,
            generation: None,
        });
        let excess = boots.len().saturating_sub(20);
        boots.drain(..excess);
    }
    let threshold = CONFIG.get().notify_min_severity.clone();
    let notify_min_severity: Severity =
        serde_json::from_value(serde_json::Value::String(threshold.clone())).with_context(
            || format!("notify_min_severity = {threshold:?}: expected info, low, high or critical"),
        )?;
    let policy_config = {
        let config = CONFIG.get();
        PolicyConfig {
            notify_min_severity,
            renotify_after: std::time::Duration::from_secs(config.renotify_after_secs),
            rate_limit: usize::try_from(config.rate_limit).unwrap_or(usize::MAX),
            rate_window: std::time::Duration::from_secs(config.rate_window_secs),
            boot_grace: std::time::Duration::from_secs(config.boot_grace_secs),
        }
    };
    let mut policy = Policy::new(policy_config, now_usec(), new_boot);
    println!(
        "relago: notifying {threshold} and above{}; {} ignored",
        if new_boot {
            format!(
                ", after a {} s boot grace period",
                policy_config.boot_grace.as_secs()
            )
        } else {
            String::new()
        },
        store.ignores().ignores.len()
    );

    let (events, mut received) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let result = detect(&start, &saved, |followed| {
            events.send(followed).ok();
        });
        if let Err(error) = result {
            eprintln!("relago: journal reader stopped: {error:#}");
        }
    });

    let (sent, mut sent_results) = mpsc::unbounded_channel::<(String, anyhow::Result<()>)>();
    let mut flush = tokio::time::interval(std::time::Duration::from_secs(1));
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("installing the SIGTERM handler")?;

    loop {
        tokio::select! {
            followed = received.recv() => {
                let event = match followed {
                    Some(Followed::Event(event)) => *event,
                    Some(Followed::Checkpoint(checkpoint)) => {
                        let state = store.state_mut();
                        state.journal_cursor = Some(checkpoint.cursor);
                        state.detectors = checkpoint
                            .detectors
                            .into_iter()
                            .map(|saved| (saved.id, DetectorState { schema: saved.schema, state: saved.state }))
                            .collect();
                        continue;
                    }
                    None => {
                        store.flush().ok();
                        bail!("the journal reader stopped");
                    }
                };
                let fingerprint = fingerprint(&event, &secret);
                let recorded = store.record(&fingerprint, &event);
                if recorded == Recorded::Duplicate {
                    println!("relago: detected {} -> {fingerprint} {recorded:?}", summary(&event));
                    continue;
                }
                let id = ProblemId(fingerprint.clone());
                let Some(problem) = store.problem(&id) else {
                    continue;
                };
                let now = now_usec();
                let decision = policy.decide(problem, store.ignores(), now);
                println!("relago: detected {} -> {fingerprint} {recorded:?}, {decision:?}", summary(&event));
                let report = (auto_send
                    && recorded == Recorded::New
                    && problem.severity >= Severity::High
                    && !matches!(decision, Decision::Silent(Why::Ignored | Why::Shadow)))
                .then(|| micro_report(problem, &SystemInfo::collect(), SendMode::Auto, &report_id(), now));
                if decision == Decision::Notify {
                    // Pending until an agent confirms it (P2-7).
                    let modal = Modal {
                        fingerprint: fingerprint.clone(),
                        ..legacy_modal(&event)
                    };
                    emitter.crash_detected(modal).await?;
                    store.mark_pending(&id)?;
                }
                if let Some(report) = report {
                    let sent = sent.clone();
                    tokio::task::spawn_blocking(move || {
                        sent.send((fingerprint, report::micro::send(&report))).ok();
                    });
                }
            }
            Some((fingerprint, result)) = sent_results.recv() => match result {
                Ok(()) => {
                    println!("relago: sent the micro report of {fingerprint}");
                    store.mark(&ProblemId(fingerprint), ProblemState::Reported, now_usec())?;
                }
                Err(error) => eprintln!("relago: could not send the micro report of {fingerprint}: {error:#}"),
            },
            _ = flush.tick() => {
                let now = now_usec();
                for batch in policy.tick(now) {
                    let modal = {
                        let Some(top) = batch.problems.iter().filter_map(|id| store.problem(id)).max_by_key(|problem| problem.severity) else {
                            continue;
                        };
                        batch_modal(top, batch.problems.len())
                    };
                    emitter.crash_detected(modal.clone()).await?;
                    for id in &batch.problems {
                        if id.0 == modal.fingerprint {
                            store.mark_pending(id)?;
                        } else {
                            store.mark(id, ProblemState::Notified, now)?;
                        }
                    }
                    println!("relago: notified {} problems found while starting ({:?})", batch.problems.len(), batch.audience);
                }
                if let Err(error) = store.flush() {
                    eprintln!("relago: could not write the store: {error:#}");
                }
            }
            Some(request) = asked.recv() => answer(request, &mut store),
            _ = hangup.recv() => match store.reload_ignores() {
                Some(note) => eprintln!("relago: {note}"),
                None => println!("relago: SIGHUP: {} ignored", store.ignores().ignores.len()),
            },
            _ = terminate.recv() => {
                store.flush().context("could not write the store on shutdown")?;
                println!("relago: stopped");
                return Ok(());
            }
        }
    }
}

fn batch_modal(problem: &Problem, count: usize) -> Modal {
    let (exe, unit) = match (&problem.subject, &problem.details) {
        (Subject::Exe { path, .. }, Details::Coredump(crash)) => {
            (path.clone(), crash.unit.clone().unwrap_or_default())
        }
        (Subject::Exe { path, .. }, _) => (path.clone(), String::new()),
        (Subject::Unit { name, .. }, _) => (String::new(), name.clone()),
        (Subject::Kernel, _) => (String::new(), String::new()),
    };
    let message = if count == 1 {
        "A problem was found while the system was starting.".to_owned()
    } else {
        format!(
            "{count} problems were found while the system was starting; this is the most serious."
        )
    };
    Modal {
        unit,
        exe,
        message,
        fingerprint: problem.fingerprint.clone(),
    }
}

fn problem_modal(problem: &Problem) -> Modal {
    let message = match &problem.details {
        Details::Coredump(crash) => {
            format!("Process crashed with a coredump ({}).", crash.signal.name)
        }
        Details::OomKill(_) => {
            "Process was killed because the system ran out of memory.".to_owned()
        }
        Details::UnitFailure(failure) => format!("Service failed ({}).", failure.result),
    };
    Modal {
        message,
        ..batch_modal(problem, 1)
    }
}

// Answers a D-Bus client's request.
fn answer(request: Request, store: &mut JsonStore) {
    match request {
        Request::Pending { caller, reply } => {
            let pending = store
                .problems()
                .filter(|problem| problem.pending_delivery && caller.may_see(problem))
                .map(problem_modal)
                .collect();
            reply.send(pending).ok();
        }
        Request::Delivered {
            caller,
            fingerprint,
            reply,
        } => {
            let id = ProblemId(fingerprint);
            let visible = store
                .problem(&id)
                .is_some_and(|problem| caller.may_see(problem));
            let result = if visible {
                store
                    .mark(&id, ProblemState::Notified, now_usec())
                    .map_err(|error| error.to_string())
            } else {
                Err(format!("no problem {id} of yours"))
            };
            reply.send(result).ok();
        }
        Request::Ignore {
            caller,
            entry,
            reply,
        } => {
            let result = store
                .ignores_mut()
                .add(caller, entry)
                .map_err(|denied| denied.to_string());
            reply.send(result).ok();
        }
        Request::Unignore {
            caller,
            entry,
            reply,
        } => {
            let result = store
                .ignores_mut()
                .remove(caller, &entry)
                .map_err(|denied| denied.to_string());
            reply.send(result).ok();
        }
        Request::ListIgnores { caller, reply } => {
            reply.send(store.ignores().visible_to(caller)).ok();
        }
    }
}

fn now_usec() -> u64 {
    relago_collect::event_usec(std::time::SystemTime::now())
}
