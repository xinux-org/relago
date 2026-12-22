// Runs the detectors (`relago_collect::detectors::ALL`) over the journal and
// forwards their events to the agent over D-Bus (RFC 0001 §11 Phase 1;
// P1-10). The D-Bus interface and `Modal` are the old ones, until the app
// replaces the agent.
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{bail, Context};
use relago_collect::fingerprint::fingerprint;
use relago_collect::runner::live::{runner, LiveSource, Start};
use relago_collect::runner::{current_boot_id, follow, Followed, Ticks};
use relago_collect::summary::{legacy_modal, summary};
use relago_proto::{Modal, ProblemId, Severity};
use relago_store::micro::{micro_report, report_id, SendMode, SystemInfo};
use relago_store::{DetectorState, JsonStore, Limits, ProblemState, ProblemStore, Recorded};
use tokio::sync::{mpsc, Mutex};
use utils::bus::Bus;
use utils::config::CONFIG;
use zbus::interface;
use zbus::object_server::SignalEmitter;

pub struct CrashQueue {
    pub pending: Arc<Mutex<Vec<Modal>>>,
}

impl Clone for CrashQueue {
    fn clone(&self) -> Self {
        Self {
            pending: Arc::clone(&self.pending),
        }
    }
}

#[interface(name = "org.relago.DaemonService")]
impl CrashQueue {
    #[zbus(signal)]
    async fn crash_detected(signal_emitter: &SignalEmitter<'_>, modal: Modal) -> zbus::Result<()>;

    async fn pop_crash(&self) -> Option<Modal> {
        self.pending.lock().await.pop()
    }

    async fn has_pending(&self) -> bool {
        !self.pending.lock().await.is_empty()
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

pub async fn run() -> anyhow::Result<()> {
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .context("installing the SIGHUP handler")?;
    tokio::spawn(async move {
        while hangup.recv().await.is_some() {
            println!("SIGHUP received: the daemon has nothing to reload, ignoring");
        }
    });

    let shared_pending: Arc<Mutex<Vec<Modal>>> = Arc::new(Mutex::new(vec![]));

    let queue_for_dbus = CrashQueue {
        pending: Arc::clone(&shared_pending),
    };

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

                println!("relago: detected {} -> {fingerprint} {recorded:?}", summary(&event));

                if recorded != Recorded::New || event.severity_hint < Severity::High {
                    continue;
                }
                let id = ProblemId(fingerprint.clone());
                let modal = legacy_modal(&event);
                shared_pending.lock().await.push(modal.clone());
                emitter.crash_detected(modal).await?;
                store.mark(&id, ProblemState::Notified, now_usec())?;
                if auto_send {
                    if let Some(problem) = store.problem(&id) {
                        let report = micro_report(problem, &SystemInfo::collect(), SendMode::Auto, &report_id(), now_usec());
                        let sent = sent.clone();
                        tokio::task::spawn_blocking(move || {
                            sent.send((fingerprint, report::micro::send(&report))).ok();
                        });
                    }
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
                if let Err(error) = store.flush() {
                    eprintln!("relago: could not write the store: {error:#}");
                }
            }
            _ = terminate.recv() => {
                store.flush().context("could not write the store on shutdown")?;
                println!("relago: stopped");
                return Ok(());
            }
        }
    }
}

fn now_usec() -> u64 {
    relago_collect::event_usec(std::time::SystemTime::now())
}
