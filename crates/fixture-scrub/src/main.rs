use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use clap::Parser;
use relago_fixture_scrub::export;
use relago_fixture_scrub::scrub::{Options, Scrubber};

// Anonymous `journalctl -o export` fixtures.
//
// Hostnames, machine IDs, boot IDs, journal sequence number IDs and user
// names are replaced with fixed fake values, consistently across all inputs
// of one run. Nothing is written if an identifier is still found afterwards.
#[derive(Parser)]
#[command(version)]
struct Args {
    // Export files to scrub; `-` reads standard input
    #[arg(required = true)]
    inputs: Vec<PathBuf>,

    // Rewrite the input files instead of writing to standard output
    #[arg(long, conflicts_with = "output_dir")]
    in_place: bool,

    // Write each scrubbed file into this directory, under its own name
    #[arg(long, value_name = "DIR")]
    output_dir: Option<PathBuf>,

    // A user name to replace even where it is not detected (repeatable)
    #[arg(long = "user", value_name = "NAME")]
    users: Vec<String>,

    // A user name to keep (repeatable); root, nobody and display managers are always kept
    #[arg(long = "keep-user", value_name = "NAME")]
    keep_users: Vec<String>,

    #[arg(
        long = "drop",
        value_name = "FIELD",
        help = "An extra field to remove (repeatable); COREDUMP and COREDUMP_ENVIRON are always removed"
    )]
    drop: Vec<String>,
}

fn read(path: &Path) -> Result<Vec<u8>> {
    if path == Path::new("-") {
        let mut buf = Vec::new();
        std::io::stdin()
            .read_to_end(&mut buf)
            .context("could not read standard input")?;
        Ok(buf)
    } else {
        std::fs::read(path).with_context(|| format!("could not read {}", path.display()))
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let to_stdout = !args.in_place && args.output_dir.is_none();
    ensure!(
        !to_stdout || args.inputs.len() == 1,
        "several inputs need --in-place or --output-dir"
    );
    ensure!(
        to_stdout || args.inputs.iter().all(|p| p != Path::new("-")),
        "standard input can only be written to standard output"
    );

    let files = args
        .inputs
        .iter()
        .map(|path| {
            let entries = export::parse(&read(path)?).with_context(|| {
                format!("{} is not in the journal export format", path.display())
            })?;
            Ok((path, entries))
        })
        .collect::<Result<Vec<_>>>()?;

    let mut scrubber = Scrubber::new(Options {
        users: args.users,
        keep_users: args.keep_users,
        drop: args.drop,
    });
    for (_, entries) in &files {
        scrubber.learn(entries);
    }

    let outputs: Vec<_> = files
        .into_iter()
        .map(|(path, entries)| (path, scrubber.scrub(entries)))
        .collect();
    let leaks: Vec<_> = outputs
        .iter()
        .flat_map(|(path, entries)| {
            scrubber
                .verify(entries)
                .into_iter()
                .map(move |leak| format!("{}: {leak}", path.display()))
        })
        .collect();
    if !leaks.is_empty() {
        eprintln!("{}", leaks.join("\n"));
        bail!("{} identifiers left after scrubbing; nothing was written. Rename them by hand or pass --user/--keep-user", leaks.len());
    }

    let total: usize = outputs.iter().map(|(_, e)| e.len()).sum();
    outputs
        .iter()
        .try_for_each(|(path, entries)| -> Result<()> {
            let bytes = export::write(entries);
            if to_stdout {
                return std::io::stdout()
                    .write_all(&bytes)
                    .context("could not write standard output");
            }
            let target = match &args.output_dir {
                Some(dir) => dir.join(path.file_name().context("input has no file name")?),
                None => (*path).clone(),
            };
            std::fs::write(&target, bytes)
                .with_context(|| format!("could not write {}", target.display()))
        })?;

    let counts: Vec<String> = scrubber
        .counts()
        .iter()
        .map(|(kind, n)| format!("{n} {kind}"))
        .collect();
    eprintln!(
        "scrubbed {total} entries in {} file(s); replaced: {}",
        outputs.len(),
        if counts.is_empty() {
            "nothing".to_owned()
        } else {
            counts.join(", ")
        }
    );
    Ok(())
}
