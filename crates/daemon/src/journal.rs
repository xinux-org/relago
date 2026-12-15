//! //! Runs the detectors (`relago_collect::detectors::ALL`) over the journal and
//! forwards their events to the agent over D-Bus (RFC 0001 §11 Phase 1;
//! P1-10). The D-Bus interface and `Modal` are the old ones, until the app
//! replaces the agent.
use std::sync::Arc;

use anyhow::{bail, Context};
use relago_collect::fingerprint::fingerprint;
use relago_collect::runner::live::{runner, LiveSource, Start};
use relago_collect::runner::{current_boot_id, follow, Ticks};
use relago_collect::summary::{legacy_modal, summary};
use relago_collect::RawEvent;
use relago_proto::{Modal, ProblemId, Severity};
use tokio::sync::{mpsc, Mutex};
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

// Runs the detectors on the journal from `start` on, calling `on_event`
// for each event, until the journal fails. Blocking.
pub fn detect(start: Start, on_event: impl FnMut(RawEvent)) -> anyhow::Result<()> {
    let boot_id = current_boot_id()?;
    let mut runner = runner(&boot_id);
    let mut source = LiveSource::open(&runner, start, &boot_id)?;
    println!(
        "relago: following the journal with {}",
        runner.ids().join(", ")
    );
    let ticks = match start {
        Start::Tail => Ticks::Live,
        Start::Boot => Ticks::WhenIdle,
    };
    follow(&mut source, &mut runner, ticks, on_event)
    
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

    let conn = zbus::connection::Builder::system()?
        .name("org.relago.DaemonService")?
        .serve_at("/org/relago/DaemonService", queue_for_dbus)?
        .build()
        .await?;

    let emitter = SignalEmitter::new(&conn, "/org/relago/DaemonService")?;

    let data_dir = CONFIG.get().data_dir.clone();
    let auto_send = CONFIG.get().auto_send;


    let (events, mut received) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let result = detect(Start::Tail, |event| {
            events.send(event).ok();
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
            event = received.recv() => {
                let Some(event) = event else {
                    bail!("the journal reader stopped");
                };
                let fingerprint = fingerprint(&event, &[]);
                let id = ProblemId(fingerprint.clone());
                let modal = legacy_modal(&event);
                shared_pending.lock().await.push(modal.clone());
                emitter.crash_detected(modal).await?;

                // notify state and auto sending
            }
            Some((fingerprint, result)) = sent_results.recv() => match result {
                Ok(()) => {
                    println!("relago: sent the micro report of {fingerprint}");
                }
                Err(error) => eprintln!("relago: could not send the micro report of {fingerprint}: {error:#}"),
            },
            _ = flush.tick() => {
                    println!("relago can't write to store")
            }
            _ = terminate.recv() => {
                println!("relago: stopped");
                return Ok(());
            }
        }
    }
}

fn now_usec() -> u64 {
    relago_collect::event_usec(std::time::SystemTime::now())
}
