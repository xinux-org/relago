// CRASH-1: application or daemon crash, from the systemd-coredump entry

use relago_journal::Entry;
use relago_proto::{Coredump, Details, DetectorId, Owner, ProblemKind, Severity, Signal, Subject};

use crate::ids::{MessageId, SD_MESSAGE_COREDUMP};
use crate::parse::{coredump, nix, owner, signal};
use crate::{Collect, Collector, Ctx, Descriptor, Detector, Event, Fields, Match, Skip, WindowId};

pub struct Crash1;

#[must_use]
pub fn make() -> Box<dyn Detector> {
    Box::new(Collect::new(Crash1))
}

impl Collector for Crash1 {
    fn descriptor(&self) -> Descriptor {
        let mut descriptor = Descriptor::new(
            DetectorId::from_static("CRASH-1"),
            vec![ProblemKind::Coredump],
        );
        descriptor.journal = vec![Match::message_id(SD_MESSAGE_COREDUMP).into()];
        descriptor
    }

    fn message_ids(&self) -> &[MessageId] {
        &[SD_MESSAGE_COREDUMP]
    }

    fn collect(&self, entry: &Entry, ctx: &Ctx) -> Result<Event, Skip> {
        let exe: String = entry.field("COREDUMP_EXE")?;
        let pid: u32 = entry.field("COREDUMP_PID")?;
        let number: u32 = entry.field("COREDUMP_SIGNAL")?;
        let boot: String = entry.field("_BOOT_ID")?;
        let at: u64 = entry
            .optional("COREDUMP_TIMESTAMP")?
            .unwrap_or(entry.realtime_usec);
        let signal_name = entry
            .optional("COREDUMP_SIGNAL_NAME")?
            .unwrap_or_else(|| signal::name(number));

        let package = nix::package(&exe);
        let program = package.as_ref().map_or_else(
            || nix::basename(&exe).to_owned(),
            |package| package.name.clone(),
        );
        if program == "relago" {
            return Err(Skip::Rejected("Relago's own crash"));
        }
        if matches!(signal_name.as_str(), "SIGQUIT" | "SIGABRT") && ctx.is_open(WindowId::SHUTDOWN)
        {
            return Err(Skip::Rejected("abort during shutdown"));
        }

        let uid = match entry.optional("COREDUMP_OWNER_UID")? {
            Some(uid) => Some(uid),
            None => entry.optional("COREDUMP_UID")?,
        };
        let owner = owner::from_uid(uid);
        let unit = match entry.optional("COREDUMP_USER_UNIT")? {
            Some(unit) => Some(unit),
            None => entry.optional("COREDUMP_UNIT")?,
        };
        let message = entry
            .get("MESSAGE")
            .map_or_else(Default::default, String::from_utf8_lossy);

        Ok(Event::from(entry)
            .at_usec(at)
            .owner(owner)
            .severity(match owner {
                Owner::User { .. } => Severity::Critical,
                Owner::System => Severity::High,
            })
            .dedup_key(format!("{boot}:{pid}:{at}"))
            .details(Details::Coredump(Coredump {
                signal: Signal {
                    number,
                    name: signal_name,
                },
                frames: coredump::frames(&message),
                comm: entry.optional("COREDUMP_COMM")?,
                unit,
                core_available: entry.get("COREDUMP_FILENAME").is_some(),
            }))
            .subject(Subject::Exe { path: exe, package }))
    }
}
