use anyhow::Context;
use clap::{arg, command, Arg, ArgAction, ArgMatches, Args, Command, FromArgMatches};

use daemon::journal;
use gui::start_listener;
use relago_collect::runner::live::Start;
use relago_collect::summary::summary;
use relago_proto::Subject;
use relago_store::micro::{micro_report, report_id, SendMode, SystemInfo};
use relago_store::{clean, read_problems};
use report::setup_key;
use std::process;
use utils::config::{Config, ConfigLayer, CONFIG};

/// Where the config is unless `--config` or `RELAGO_CONFIG` says otherwise.
/// The NixOS module passes `--config <data-dir>/config.toml`.
const DEFAULT_CONFIG: &str = "/var/lib/relago/config.toml";

#[allow(clippy::too_many_lines)]
pub fn run() -> anyhow::Result<()> {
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
        .arg(
            Arg::new("config")
                .long("config")
                .value_name("FILE")
                .env("RELAGO_CONFIG")
                .default_value(DEFAULT_CONFIG)
                .global(true)
                .help("The config file"),
        )
        .subcommand(
            Command::new("exec")
                .about("Run daemon")
                .arg(Arg::new("exec").required(true).action(ArgAction::Append)),
        )
        .subcommand(Command::new("daemon").about("Run daemon").arg(arg!([NAME])))
        .subcommand(
            Command::new("detect")
                .about("Run the detectors on the journal and print what they detect")
                .long_about(
                    "Runs every detector on new journal entries, as the daemon does, and prints \
                     each problem found. Needs read access to the journal: root, or a member of \
                     systemd-journal. Sends nothing.",
                )
                .arg(
                    Arg::new("replay")
                        .long("replay")
                        .action(ArgAction::SetTrue)
                        .help("Start from the beginning of the current boot"),
                ),
        )
        .subcommand(Command::new("gui").about("Run notification-report"))
        .subcommand(Command::new("problems").about("List the problems the daemon has stored"))
        .subcommand(ignore_command(
            "ignore",
            "Stop notifications for a problem, a package or a unit",
        ))
        .subcommand(ignore_command(
            "unignore",
            "Notify again what `relago ignore` stopped",
        ))
        .subcommand(Command::new("ignores").about("List the ignore entries you see"))
        .subcommand(
            Command::new("clean")
                .about("Remove the stored problems and the daemon's state, for debugging")
                .long_about(
                    "Removes the problem store from the data dir: every problem, the journal \
                     cursor, detector state and machine secret. The config and keys stay. Stop \
                     the daemon first, or it writes its state back; when started again it reads \
                     the journal from its tail.",
                ),
        )
        .subcommand(
            Command::new("send")
                .about("Send the micro report of a stored problem to the server")
                .long_about("Builds the micro report of one stored")
                .arg(
                    Arg::new("problem").required(true).help(
                        "The problem's fingerprint, or its start as `relago problems` shows it",
                    ),
                )
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .action(ArgAction::SetTrue)
                        .help("Print the report only"),
                ),
        )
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

    let config_file = matches
        .get_one::<String>("config")
        .map_or(DEFAULT_CONFIG, String::as_str);

    // Processes started from here (the agent starts `relago reporter`) use
    // the same config. Set while the process still has one thread.
    std::env::set_var("RELAGO_CONFIG", config_file);

    if let Some(("gui", _)) = matches.subcommand() {
        return run_agent();
    }
    // The ignore commands only talk to the daemon over D-Bus.
    if let Some((name @ ("ignore" | "unignore" | "ignores"), sub_matches)) = matches.subcommand() {
        return run_ignores(name, sub_matches);
    }

    // `detect` is for anyone who can read the journal, so it needs neither
    // the daemon's config nor access to it.
    if let Some(("detect", sub_matches)) = matches.subcommand() {
        let start = if sub_matches.get_flag("replay") {
            Start::Boot
        } else {
            Start::Tail
        };
        // Detection only: no saved state, and checkpoints are not kept.
        return journal::detect(&start, &std::collections::BTreeMap::new(), |followed| {
            if let relago_collect::runner::Followed::Event(event) = followed {
                println!("{}", summary(&event));
            }
        })
        .context("relago detect stopped");
    }
    // `configure` writes the config, creating it if needed, so it must not
    // need it first.
    if let Some(("configure", sub_matches)) = matches.subcommand() {
        return Config::save_config(config_file, ConfigLayer::from_arg_matches(sub_matches)?);
    }

    let config =
        Config::get_config(config_file).with_context(|| format!("loading {config_file}"))?;
    CONFIG.set(move || config.clone());
    let tmp_dir = CONFIG.get().tmp_dir.to_string_lossy().into_owned();

    handle_matches(&matches, tmp_dir)
}

#[allow(clippy::too_many_lines)]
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
        // Some(("gui", _sub_matches)) => {
        //     let runtime = tokio::runtime::Runtime::new()?;
        //     runtime.block_on(async {
        //         println!("GUI Agent started. Listening for crash signals...");

        //         match start_listener().await {
        //             Ok(_conn) => {
        //                 // CRITICAL: This keeps the block_on from returning.
        //                 // Without this, the program would exit immediately.
        //                 std::future::pending::<()>().await;
        //             }
        //             Err(why) => {
        //                 eprintln!("Failed to start D-Bus listener: {why:?}");
        //                 std::process::exit(1);
        //             }
        //         }
        //     });
        //     Ok(())
        // }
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
                fingerprint: String::new(),
            };
            gui::start_gui(modal);
            Ok(())
        }
        Some(("problems", _)) => {
            let mut problems = read_problems(&CONFIG.get().data_dir)?;
            problems.sort_by_key(|problem| std::cmp::Reverse(problem.last_seen));
            for problem in &problems {
                println!(
                    "{}  {:<8} {:<8} {:<7} {:>4}x  {}",
                    short(&problem.fingerprint),
                    format!("{:?}", problem.severity).to_lowercase(),
                    format!("{:?}", problem.state).to_lowercase(),
                    problem.detector.as_str(),
                    problem.count,
                    match &problem.subject {
                        Subject::Exe { path, .. } => path.clone(),
                        Subject::Unit { name, .. } => name.clone(),
                        Subject::Kernel => "kernel".to_owned(),
                    }
                );
            }
            println!("{} problems", problems.len());
            Ok(())
        }
        Some(("clean", _)) => {
            let data_dir = CONFIG.get().data_dir.clone();
            let removed = clean(&data_dir)
                .with_context(|| format!("could not clean {}", data_dir.display()))?;
            for path in &removed {
                println!("removed {}", path.display());
            }
            if removed.is_empty() {
                println!("nothing to remove in {}", data_dir.display());
            }
            Ok(())
        }
        Some(("send", sub_matches)) => {
            let wanted = sub_matches
                .get_one::<String>("problem")
                .map(String::as_str)
                .unwrap_or_default();
            let problems = read_problems(&CONFIG.get().data_dir)?;
            let matching: Vec<_> = problems
                .iter()
                .filter(|problem| {
                    problem.fingerprint.starts_with(wanted) || short(&problem.fingerprint) == wanted
                })
                .collect();
            let [problem] = matching.as_slice() else {
                anyhow::bail!(
                    "{} problems match `{wanted}`; give more of the fingerprint",
                    matching.len()
                );
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| {
                    u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
                });
            let report = micro_report(
                problem,
                &SystemInfo::collect(),
                SendMode::Manual,
                &report_id(),
                now,
            );
            println!("{}", serde_json::to_string_pretty(&report)?);
            if sub_matches.get_flag("dry-run") {
                return Ok(());
            }
            report::micro::send(&report)?;
            println!("sent to {}", CONFIG.get().server);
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

/// A fingerprint as `relago problems` shows it: `fp_v1:` and 12 digits.
fn short(fingerprint: &str) -> &str {
    fingerprint.get(..18).unwrap_or(fingerprint)
}

fn run_agent() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        start_listener()
            .await
            .context("failed to start dbus listener")?;
        std::future::pending::<()>().await;
        Ok(())
    })
}

fn ignore_command(name: &'static str, about: &'static str) -> Command {
    Command::new(name)
        .about(about)
        .arg(
            Arg::new("what")
                .required(true)
                .value_name("WHAT")
                .help("A fingerprint (fp_v1:…), package:NAME or unit:NAME"),
        )
        .arg(
            Arg::new("everyone")
                .long("everyone")
                .action(ArgAction::SetTrue)
                .help("For everyone's problems, not only yours (admins only)"),
        )
}

/// `relago ignore`, `unignore` and `ignores`, through the daemon.
fn run_ignores(name: &str, sub_matches: &ArgMatches) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let daemon = gui::daemon().await.context("could not reach the daemon")?;
        if name == "ignores" {
            for (kind, value, everyone) in daemon.list_ignores().await? {
                println!(
                    "{kind}:{value}{}",
                    if everyone { "  (everyone)" } else { "" }
                );
            }
            return Ok(());
        }
        let what = sub_matches
            .get_one::<String>("what")
            .map(String::as_str)
            .unwrap_or_default();
        let (kind, value) = if what.starts_with("fp_v1:") {
            ("fingerprint", what)
        } else if let Some(package) = what.strip_prefix("package:") {
            ("package", package)
        } else if let Some(unit) = what.strip_prefix("unit:") {
            ("unit", unit)
        } else {
            anyhow::bail!("{what}: expected a fingerprint (fp_v1:…), package:NAME or unit:NAME");
        };
        let everyone = sub_matches.get_flag("everyone");
        let changed = if name == "ignore" {
            daemon.ignore(kind, value, everyone).await?
        } else {
            daemon.unignore(kind, value, everyone).await?
        };
        println!(
            "{what}: {}",
            match (name, changed) {
                ("ignore", true) => "ignored",
                ("ignore", false) => "already ignored",
                (_, true) => "no longer ignored",
                (_, false) => "was not ignored",
            }
        );
        Ok(())
    })
}
