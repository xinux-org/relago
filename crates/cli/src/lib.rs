use anyhow::Context;
use clap::{arg, command, Arg, ArgAction, ArgMatches, Args, Command, FromArgMatches};

use daemon::journal;
use gui::start_listener;
use report::setup_key;
use std::process;
use utils::config::{Config, ConfigLayer, CONFIG};

const CONFIG_FILE: &str = "/var/lib/relago/config.toml";

pub fn run() -> anyhow::Result<()> {
    let config =
        Config::get_config(CONFIG_FILE).with_context(|| format!("loading {CONFIG_FILE}"))?;
    CONFIG.set(move || config.clone());

    let tmp_dir = CONFIG.get().tmp_dir.to_string_lossy().into_owned();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .init();

    let matches = command!() // requires `cargo` feature
        // without a subcommand clap prints the usage and exits with code 2.
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("exec")
                .about("Run daemon")
                .arg(Arg::new("exec").required(true).action(ArgAction::Append)),
        )
        .subcommand(Command::new("daemon").about("Run daemon").arg(arg!([NAME])))
        .subcommand(Command::new("gui").about("Run notification-report"))
        .subcommand(
            Command::new("report")
                .about("Report journal entries to JSON file")
                .arg(
                    Arg::new("output")
                        .short('o')
                        .long("output")
                        .value_name("DIR")
                        .help("Output directory for report"), // .default_value(CONFIG.get().tmp_dir.as_os_str().to_owned()),
                )
                .arg(
                    Arg::new("recent")
                        .short('r')
                        .long("recent")
                        .value_name("NUM")
                        .help("Report only N most recent entries (from tail)"),
                )
                .arg(
                    Arg::new("nixos-config")
                        .long("nixos-config")
                        .value_name("PATH")
                        .help("Path to NixOS configuration directory (e.g., ~/nix-conf)"),
                )
                .arg(
                    Arg::new("encrypt-key")
                        .short('e')
                        .long("encrypt-key")
                        .value_name("PATH")
                        .help("Path to PGP public key file for encrypting the report"),
                ),
        )
        .subcommand(ConfigLayer::augment_args(
            Command::new("configure").about("Manage configuration via CLI"),
        ))
        .subcommand(
            Command::new("reporter")
                .about("Launch crash reporter GUI")
                .arg(
                    Arg::new("unit")
                        .short('u')
                        .long("unit")
                        .value_name("UNIT")
                        .help("Unit name")
                        .default_value("test"),
                )
                .arg(
                    Arg::new("exe")
                        .short('e')
                        .long("exe")
                        .value_name("EXE")
                        .help("Executable name")
                        .default_value("test"),
                )
                .arg(
                    Arg::new("message")
                        .short('m')
                        .long("message")
                        .value_name("MESSAGE")
                        .help("Crash message")
                        .default_value("Coredump"),
                ),
        )
        .subcommand(Command::new("setup-key").about("Setup GPG keys"))
        .get_matches();
    handle_matches(&matches, tmp_dir)
}

fn handle_matches(matches: &ArgMatches, tmp_dir: String) -> anyhow::Result<()> {
    match matches.subcommand() {
        Some(("exec", sub_matches)) => {
            let r = sub_matches
                .get_many::<String>("exec")
                .unwrap_or_default()
                .map(std::string::String::as_str)
                .collect::<Vec<_>>();

            let cmd = r
                .first()
                .ok_or_else(|| anyhow::anyhow!("no exec argument provided"))?;
            cmd_exec(cmd)?;
            Ok(())
        }
        Some(("report", sub_matches)) => {
            let output_dir = sub_matches
                .get_one::<String>("output")
                .cloned()
                .unwrap_or(tmp_dir);

            let mut builder = report::ReportBuilder::new(&output_dir).system_info();

            match sub_matches
                .get_one::<String>("recent")
                .and_then(|s| s.parse::<usize>().ok())
            {
                Some(n) => builder = builder.journal(report::JournalMode::Recent(n)),
                None => builder = builder.journal(report::JournalMode::All),
            }

            if let Some(path) = sub_matches.get_one::<String>("nixos-config") {
                builder = builder.nixos_config(path);
            }

            if let Some(key) = sub_matches.get_one::<String>("encrypt-key") {
                builder = builder.encrypt(key);
            }

            builder.build()?;
            Ok(())
        }
        Some(("daemon", _sub_matches)) => {
            println!("Relago daemon application is started without fuckery!!!");
            let runtime = tokio::runtime::Runtime::new()?;

            // propagate the daemon's error, so the process exits non-zero
            // and systemd's `Restart=on-failure` restarts it.
            runtime
                .block_on(journal::run())
                .context("relago daemon stopped")
        }
        Some(("gui", _sub_matches)) => {
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(async {
                println!("GUI Agent started. Listening for crash signals...");

                match start_listener().await {
                    Ok(_conn) => {
                        // CRITICAL: This keeps the block_on from returning.
                        // Without this, the program would exit immediately.
                        std::future::pending::<()>().await;
                    }
                    Err(why) => {
                        eprintln!("Failed to start D-Bus listener: {why:?}");
                        std::process::exit(1);
                    }
                }
            });
            Ok(())
        }
        Some(("reporter", sub_matches)) => {
            let modal = relago_proto::Modal {
                unit: sub_matches
                    .get_one::<String>("unit")
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_owned()),
                exe: sub_matches
                    .get_one::<String>("exe")
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_owned()),
                message: sub_matches
                    .get_one::<String>("message")
                    .cloned()
                    .unwrap_or_else(|| "A crash was detected.".to_owned()),
            };
            gui::start_gui(modal);
            Ok(())
        }
        Some(("configure", sub_matches)) => {
            Config::save_config(CONFIG_FILE, ConfigLayer::from_arg_matches(sub_matches)?)?;
            Ok(())
        }
        Some(("setup-key", _sub_matches)) => {
            setup_key::init()?;
            Ok(())
        }
        // Unreachable with `subcommand_required(true)`, but never exit 0 here.
        Some((name, _)) => anyhow::bail!("unknown subcommand `{name}`"),
        None => anyhow::bail!("no subcommand given"),
    }
}

// TODO: May be we are depricating in feauture
fn cmd_exec(cmd: &str) -> anyhow::Result<()> {
    let output = process::Command::new(cmd)
        .output()
        .context("Failed to execute command")?;

    // failing command makes `relago exec` fail too.
    if !output.status.success() {
        anyhow::bail!(
            "{cmd} failed with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    Ok(())
}
