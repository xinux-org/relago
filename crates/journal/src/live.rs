// The live systemd journal (feature `live`, Linux only). Entries come out as
// the same `Entry` an export file gives, so detectors cannot tell them apart.

use std::time::Duration;

use anyhow::{Context, Result};
use systemd::journal::{self, JournalSeek, JournalWaitResult};

use crate::Entry;

// Where to move the read position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seek {
    Head,
    Tail,
    Cursor(String),
    // Microseconds since the epoch.
    Realtime(u64),
}

pub struct Journal(journal::Journal);

impl Journal {
    // Opens every journal file of this machine the process may read: the
    // system journal, and other users' journals for members of
    // `systemd-journal`.
    pub fn open() -> Result<Self> {
        let mut journal = journal::OpenOptions::default()
            .local_only(true)
            .open()
            .context("could not open the journal")?;
        // The default limit truncates values above 64 KiB; read them whole.
        journal
            .set_data_threshold(0)
            .context("could not lift the journal data threshold")?;
        Ok(Self(journal))
    }

    // Only shows entries with `field=value`. Matches on different fields
    // must all hold; matches on the same field are alternatives. Install them
    // before seeking.
    pub fn add_match(&mut self, field: &str, value: &str) -> Result<&mut Self> {
        self.0
            .match_add(field, value)
            .with_context(|| format!("could not add the match {field}={value}"))?;
        Ok(self)
    }

    // Starts a new group of matches; an entry is shown if any group holds.
    pub fn or(&mut self) -> Result<&mut Self> {
        self.0.match_or().context("could not add a match group")?;
        Ok(self)
    }

    // Only shows entries of one boot.
    pub fn match_boot(&mut self, boot_id: &str) -> Result<&mut Self> {
        self.add_match("_BOOT_ID", boot_id)
    }

    // Removes all matches.
    pub fn flush_matches(&mut self) -> Result<&mut Self> {
        self.0
            .match_flush()
            .context("could not remove the matches")?;
        Ok(self)
    }

    pub fn seek(&mut self, seek: Seek) -> Result<()> {
        let to = match seek {
            Seek::Head => JournalSeek::Head,
            Seek::Tail => JournalSeek::Tail,
            Seek::Cursor(cursor) => JournalSeek::Cursor { cursor },
            Seek::Realtime(usec) => JournalSeek::ClockRealtime { usec },
        };
        self.0.seek(to).context("could not seek in the journal")
    }

    // The next entry, or `None` at the end.
    pub fn next_entry(&mut self) -> Result<Option<Entry>> {
        let moved = self.0.next().context("could not read the journal")?;
        (moved > 0).then(|| self.current()).transpose()
    }

    // The previous entry, or `None` at the start.
    pub fn previous_entry(&mut self) -> Result<Option<Entry>> {
        let moved = self.0.previous().context("could not read the journal")?;
        (moved > 0).then(|| self.current()).transpose()
    }

    // The remaining entries, up to the current end of the journal.
    pub fn entries(&mut self) -> impl Iterator<Item = Result<Entry>> + '_ {
        std::iter::from_fn(|| self.next_entry().transpose())
    }

    // Waits until the journal changes, or `timeout` passes. Returns whether
    // it changed.
    pub fn wait(&mut self, timeout: Option<Duration>) -> Result<bool> {
        let result = self
            .0
            .wait(timeout)
            .context("could not wait for the journal")?;
        Ok(!matches!(result, JournalWaitResult::Nop))
    }

    // The entry at the read position.
    fn current(&mut self) -> Result<Entry> {
        let cursor = self.0.cursor().context("could not read the cursor")?;
        let realtime = self
            .0
            .timestamp_usec()
            .context("could not read the timestamp")?;
        self.0.restart_data();
        let data = std::iter::from_fn(|| {
            self.0
                .enumerate_data()
                .map(|field| {
                    field.map(|field| {
                        (
                            String::from_utf8_lossy(field.name()).into_owned(),
                            field.value().unwrap_or_default().to_vec(),
                        )
                    })
                })
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()
        .context("could not read the entry's fields")?;
        let address = [
            ("__CURSOR".to_owned(), cursor.into_bytes()),
            (
                "__REALTIME_TIMESTAMP".to_owned(),
                realtime.to_string().into_bytes(),
            ),
        ];
        Entry::from_fields(address.into_iter().chain(data))
    }
}
