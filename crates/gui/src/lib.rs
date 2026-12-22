pub(crate) mod locales;
pub mod window;

use crate::locales::{detect_language, CACHE, LOCALES};
use crate::window::App;

use fluent_zero::{set_lang, t};
use futures_util::StreamExt;
use notify_rust::Notification;
use relago_proto::Modal;
use relm4::adw;
use relm4::gtk::gio;
use std::process::Command;
use utils::bus::Bus;
use zbus::proxy;
use zbus::Connection;
mod icon_names {
    #![allow(unused)]
    pub use shipped::*; // Include all shipped icons by default
    include!(concat!(env!("OUT_DIR"), "/icon_names.rs"));
}

#[proxy(
    interface = "org.relago.DaemonService",
    default_service = "org.relago.DaemonService",
    default_path = "/org/relago/DaemonService"
)]
pub trait DaemonService {
    // crash_detected async or sync ??
    #[zbus(signal)]
    async fn crash_detected(&self, modal: Modal) -> zbus::Result<()>;
    async fn pending_notifications(&self) -> zbus::Result<Vec<Modal>>;
    async fn mark_delivered(&self, fingerprint: &str) -> zbus::Result<()>;
    async fn ignore(&self, kind: &str, value: &str, everyone: bool) -> zbus::Result<bool>;
    async fn unignore(&self, kind: &str, value: &str, everyone: bool) -> zbus::Result<bool>;
    async fn list_ignores(&self) -> zbus::Result<Vec<(String, String, bool)>>;
}

// The daemon's interface on the bus `RELAGO_DBUS` names.
pub async fn daemon() -> anyhow::Result<DaemonServiceProxy<'static>> {
    let conn = match Bus::from_env()? {
        Bus::System => Connection::system().await?,
        Bus::Session => Connection::session().await?,
    };
    Ok(DaemonServiceProxy::new(&conn).await?)
}

async fn show(proxy: &DaemonServiceProxy<'_>, modal: &Modal) {
    println!("Showing a problem in unit: {}", modal.unit);
    if let Err(e) = Notification::new()
        .summary(&t!("notification-crash-detected"))
        .body(&modal.message)
        .icon("dialog-error")
        .show()
    {
        eprintln!("Failed to show notification: {e}");
    }
    reporter(modal);
    if !modal.fingerprint.is_empty() {
        if let Err(e) = proxy.mark_delivered(&modal.fingerprint).await {
            eprintln!("Failed to confirm delivery of {}: {e}", modal.fingerprint);
        }
    }
}

pub async fn start_listener() -> anyhow::Result<()> {
    let bus = Bus::from_env()?;
    let conn = match bus {
        Bus::System => Connection::system().await?,
        Bus::Session => Connection::session().await?,
    };
    let proxy = DaemonServiceProxy::new(&conn).await?;
    let mut stream = proxy.receive_crash_detected().await?;
    let owner = zbus::fdo::DBusProxy::new(&conn)
        .await?
        .get_name_owner("org.relago.DaemonService".try_into()?)
        .await
        .map_or_else(|_| "nobody yet".to_owned(), |owner| owner.to_string());
    println!("Agent is idling on the {bus} bus; org.relago.DaemonService is owned by {owner}");

    match proxy.pending_notifications().await {
        Ok(pending) => {
            for modal in &pending {
                show(&proxy, modal).await;
            }
        }
        Err(e) => eprintln!("No pending notifications fetched: {e}"),
    }

    while let Some(signal) = stream.next().await {
        match signal.args() {
            Ok(args) => show(&proxy, &args.modal).await,
            Err(e) => eprintln!("Failed to parse signal arguments: {e}"),
        }
    }
    Ok(())
}

fn reporter(modal: &Modal) {
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(e) => {
            eprintln!("cannot locate own executable to launch reporter: {e}");
            return;
        }
    };

    let reporter_spawn = tokio::process::Command::new(exe)
        .arg("reporter")
        .arg("-u")
        .arg(&modal.unit)
        .arg("-e")
        .arg(&modal.exe)
        .arg("-m")
        .arg(&modal.message)
        .spawn();

    match reporter_spawn {
        Ok(mut child) => {
            tokio::spawn(async move {
                match child.wait().await {
                    Ok(status) if !status.success() => {
                        eprintln!("Reporter GUI exited with {status}");
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("Failed to wait on reporter GUI: {e}"),
                }
            });
        }
        Err(_) => {
            eprintln!("Something failed on gui");
        }
    }
}

pub fn get_log_tail(n: u32) -> anyhow::Result<String> {
    let exe = std::env::current_exe()?;

    let cmd = Command::new(exe)
        .arg("report")
        .arg("-r")
        .arg(format!("{n}"))
        .output()?;
    String::from_utf8(cmd.stdout).map_err(anyhow::Error::new)
}

pub fn start_gui(modal: Modal) {
    relm4_icons::initialize_icons(icon_names::GRESOURCE_BYTES, icon_names::RESOURCE_PREFIX);

    let app = adw::Application::new(
        Some("org.relago.Reporter"),
        gio::ApplicationFlags::NON_UNIQUE,
    );

    let language = detect_language();
    set_lang(language);

    relm4::RelmApp::from_app(app)
        .with_args(vec![])
        .run::<App>(modal);
}
