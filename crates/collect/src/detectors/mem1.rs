// MEM-1: systemd-oomd killed a unit under memory pressure (RFC 0002 §5;

use relago_journal::Entry;
use relago_proto::{Details, DetectorId, Killer, OomKill, Owner, ProblemKind, Severity, Subject};

use crate::ids::{MessageId, SD_MESSAGE_UNIT_OOMD_KILL};
use crate::parse::{owner, unit};
use crate::{Collect, Collector, Ctx, Descriptor, Detector, Event, Fields, Match, Skip};

pub struct Mem1;

#[must_use]
pub fn make() -> Box<dyn Detector> {
    Box::new(Collect::new(Mem1))
}

impl Collector for Mem1 {
    fn descriptor(&self) -> Descriptor {
        let mut descriptor =
            Descriptor::new(DetectorId::from_static("MEM-1"), vec![ProblemKind::OomKill]);
        descriptor.journal = vec![Match::message_id(SD_MESSAGE_UNIT_OOMD_KILL).into()];
        descriptor
    }

    fn message_ids(&self) -> &[MessageId] {
        &[SD_MESSAGE_UNIT_OOMD_KILL]
    }

    fn collect(&self, entry: &Entry, _ctx: &Ctx) -> Result<Event, Skip> {
        let boot: String = entry.field("_BOOT_ID")?;
        let (name, user) = match entry.optional::<String>("USER_UNIT")? {
            Some(name) => (name, true),
            None => (entry.field("UNIT")?, false),
        };
        let owner = if user {
            owner::from_uid(entry.optional("_UID")?)
        } else {
            Owner::System
        };
        let app_id = unit::app_id(&name);

        Ok(Event::from(entry)
            .owner(owner)
            .severity(match owner {
                Owner::User { .. } => Severity::Critical,
                Owner::System => Severity::High,
            })
            .dedup_key(format!("{boot}:{name}:{}", entry.realtime_usec))
            .details(Details::OomKill(OomKill {
                killer: Killer::Oomd,
                app_id,
                constraint: None,
                anon_rss_kib: None,
            }))
            .subject(Subject::Unit { name, user }))
    }
}
