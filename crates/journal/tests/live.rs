// The live journal and an export of it must give the same `Entry`
// Needs a running journald and read access to this user's own entries, so it
// is ignored by default; on Linux run
//
//     cargo test -p relago-journal --features live -- --ignored

#![cfg(feature = "live")]

use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{ensure, Context, Result};
use relago_journal::live::{Journal, Seek};
use relago_journal::{export, Entry};

#[test]
#[ignore = "needs a running journald"]
#[allow(clippy::all)]
fn live_journal_matches_export() -> Result<()> {
    let tag = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let status = systemd::journal::send(&[
        "MESSAGE=relago-journal live test",
        &format!("RELAGO_TEST={tag}"),
        "RELAGO_MULTILINE=one\ntwo",
        "RELAGO_CONTROL=\u{1}",
    ]);
    ensure!(status >= 0, "sd_journal_send failed: {status}");

    let live = first_entry(&tag, &Seek::Head)?;

    let output = Command::new("journalctl")
        .args(["--no-pager", "-o", "export", &format!("RELAGO_TEST={tag}")])
        .output()
        .context("could not run journalctl")?;
    ensure!(
        output.status.success(),
        "journalctl failed: {}",
        output.status
    );
    assert_eq!(export::entries(&output.stdout)?, [live.clone()]);

    assert_eq!(first_entry(&tag, &Seek::Cursor(live.cursor.clone()))?, live);
    assert_eq!(live.get("RELAGO_MULTILINE"), Some(&b"one\ntwo"[..]));
    Ok(())
}

fn first_entry(tag: &str, seek: &Seek) -> Result<Entry> {
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(10))
        .context("deadline out of range")?;
    loop {
        let mut journal = Journal::open()?;
        journal.add_match("RELAGO_TEST", tag)?;
        journal.seek(seek.clone())?;
        if let Some(entry) = journal.next_entry()? {
            return Ok(entry);
        }
        ensure!(
            Instant::now() < deadline,
            "the test entry never reached the journal"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
