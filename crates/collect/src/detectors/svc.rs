// SVC-1 (system service failed) and SVC-2 (user service failed): one
// implementation, for the system manager or for user managers.
//
// A failure opens a pending record in the detector's state. If the unit is
// started again within 60 s, the failure is emitted as recovered (Low);
// otherwise a tick emits it as not recovered (High). Pending records are
// state, so they survive a daemon restart.

use std::collections::BTreeMap;
use std::time::Instant;

use relago_journal::Entry;
use relago_proto::{Details, DetectorId, Owner, ProblemKind, Severity, Subject, UnitFailure};
use serde::{Deserialize, Serialize};

use crate::event::{from_usec, to_usec};
use crate::ids::{
    MessageId, SD_MESSAGE_UNIT_FAILURE_RESULT, SD_MESSAGE_UNIT_PROCESS_EXIT,
    SD_MESSAGE_UNIT_RESTART_SCHEDULED, SD_MESSAGE_UNIT_STARTED,
};
use crate::parse::{owner, unit};
use crate::{
    Ctx, Descriptor, Detector, DetectorInput, DetectorOutput, Event, Fields, Match, MatchGroup,
    WindowId,
};

// A failed unit started again within this time has recovered.
const RECOVERY_USEC: u64 = 60_000_000;

// Results reported by other detectors: CRASH-1 for core dumps, MEM-1 and
// MEM-2 for OOM kills
const REPORTED_ELSEWHERE: &[&str] = &["core-dump", "oom-kill"];

// Units whose failure is not a system bug
const IGNORED: &[&str] = &[
    "systemd-networkd-wait-online.service",
    "NetworkManager-wait-online.service",
];

const IDS: &[MessageId] = &[
    SD_MESSAGE_UNIT_PROCESS_EXIT,
    SD_MESSAGE_UNIT_FAILURE_RESULT,
    SD_MESSAGE_UNIT_RESTART_SCHEDULED,
    SD_MESSAGE_UNIT_STARTED,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Manager {
    System,
    User,
}

impl Manager {
    const fn unit_field(self) -> &'static str {
        match self {
            Self::System => "UNIT",
            Self::User => "USER_UNIT",
        }
    }

    const fn invocation_field(self) -> &'static str {
        match self {
            Self::System => "INVOCATION_ID",
            Self::User => "USER_INVOCATION_ID",
        }
    }
}

pub struct Svc {
    descriptor: Descriptor,
    manager: Manager,
}

// SVC-1: units of the system manager, PID 1.
#[must_use]
pub fn make_system() -> Box<dyn Detector> {
    let mut group: Vec<Match> = IDS.iter().map(|id| Match::message_id(*id)).collect();
    group.push(Match::new("_PID", "1"));
    make("SVC-1", Manager::System, vec![MatchGroup(group)])
}

// SVC-2: units of user managers. A match cannot say "`_UID` is not 0", so
// that is checked on each entry.
#[must_use]
pub fn make_user() -> Box<dyn Detector> {
    let group = IDS.iter().map(|id| Match::message_id(*id)).collect();
    make("SVC-2", Manager::User, vec![MatchGroup(group)])
}

fn make(id: &'static str, manager: Manager, journal: Vec<MatchGroup>) -> Box<dyn Detector> {
    let mut descriptor =
        Descriptor::new(DetectorId::from_static(id), vec![ProblemKind::UnitFailure]);
    descriptor.journal = journal;
    Box::new(Svc {
        descriptor,
        manager,
    })
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    units: BTreeMap<String, UnitState>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UnitState {
    // last `PROCESS_EXIT`; it belongs to a failure of the same invocation.
    exit: Option<Exit>,
    // last `RESTART_SCHEDULED`.
    restart: Option<Restart>,
    pending: Option<Pending>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Exit {
    invocation: String,
    at_usec: u64,
    code: Option<String>,
    status: Option<u32>,
    cursor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Restart {
    invocation: String,
    at_usec: u64,
    count: u32,
    cursor: String,
}

impl State {
    fn prune(&mut self, now: Option<u64>) {
        let stale = |at: u64| now.is_some_and(|now| at.saturating_add(RECOVERY_USEC) <= now);
        self.units.retain(|_, unit| {
            unit.exit.take_if(|exit| stale(exit.at_usec));
            unit.restart.take_if(|restart| stale(restart.at_usec));
            unit.exit.is_some() || unit.restart.is_some() || unit.pending.is_some()
        });
    }
}

// A failure waiting to see whether the unit recovers.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pending {
    unit: String,
    uid: Option<u32>,
    invocation: String,
    at_usec: u64,
    boot_id: String,
    result: String,
    exit_code: Option<String>,
    exit_status: Option<u32>,
    restart_count: u32,
    evidence: Vec<String>,
}

// What one entry says about a unit.
struct Message {
    id: MessageId,
    unit: String,
    uid: Option<u32>,
    invocation: String,
    key: String,
}

impl Detector for Svc {
    fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    fn on_input(&mut self, input: DetectorInput<'_>, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        let DetectorInput::Entry(entry) = input else {
            return Vec::new();
        };
        let Some(message) = self.message(entry) else {
            return Vec::new();
        };
        let Ok(mut state) = ctx.state::<State>() else {
            return Vec::new();
        };
        let shutdown = ctx.is_open(WindowId::SHUTDOWN);
        let pending = Self::apply(&mut state, &message, entry, shutdown);
        state.prune(None);
        ctx.set_state(&state).ok();
        pending
            .into_iter()
            .filter_map(|(pending, recovered)| self.emit(pending, recovered))
            .collect()
    }

    fn on_tick(&mut self, _now: Instant, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        let Ok(mut state) = ctx.state::<State>() else {
            return Vec::new();
        };
        let now = to_usec(ctx.now());
        let expired: Vec<Pending> = state
            .units
            .values_mut()
            .filter(|unit| {
                unit.pending
                    .as_ref()
                    .is_some_and(|pending| pending.at_usec.saturating_add(RECOVERY_USEC) <= now)
            })
            .filter_map(|unit| unit.pending.take())
            .collect();
        state.prune(Some(now));
        ctx.set_state(&state).ok();
        expired
            .into_iter()
            .filter_map(|pending| self.emit(pending, false))
            .collect()
    }
}

impl Svc {
    // The entry as a message of this detector's manager, or `None`.
    fn message(&self, entry: &Entry) -> Option<Message> {
        let id = entry.optional::<MessageId>("MESSAGE_ID").ok().flatten()?;
        if !IDS.contains(&id) {
            return None;
        }
        let uid = entry.optional::<u32>("_UID").ok().flatten();
        match self.manager {
            Manager::System if entry.get_str("_PID") != Some("1") => return None,
            Manager::User if uid.unwrap_or(0) == 0 => return None,
            Manager::System | Manager::User => {}
        }
        let unit = entry.get_str(self.manager.unit_field())?.to_owned();
        let invocation = entry
            .get_str(self.manager.invocation_field())
            .unwrap_or_default()
            .to_owned();
        let key = match (self.manager, uid) {
            (Manager::User, Some(uid)) => format!("{uid}:{unit}"),
            _ => unit.clone(),
        };
        Some(Message {
            id,
            unit,
            uid: (self.manager == Manager::User).then_some(uid).flatten(),
            invocation,
            key,
        })
    }

    fn apply(
        state: &mut State,
        message: &Message,
        entry: &Entry,
        shutdown: bool,
    ) -> Vec<(Pending, bool)> {
        let unit = state.units.entry(message.key.clone()).or_default();
        let cursor = entry.cursor.clone();
        let mut decided = Vec::new();

        if message.id == SD_MESSAGE_UNIT_PROCESS_EXIT {
            unit.exit = Some(Exit {
                invocation: message.invocation.clone(),
                at_usec: entry.realtime_usec,
                code: entry.optional("EXIT_CODE").ok().flatten(),
                status: entry.optional("EXIT_STATUS").ok().flatten(),
                cursor,
            });
        } else if message.id == SD_MESSAGE_UNIT_RESTART_SCHEDULED {
            let count = entry.optional("N_RESTARTS").ok().flatten().unwrap_or(0);
            if let Some(pending) = unit
                .pending
                .as_mut()
                .filter(|pending| pending.invocation == message.invocation)
            {
                pending.restart_count = count;
                pending.evidence.push(cursor.clone());
            }
            unit.restart = Some(Restart {
                invocation: message.invocation.clone(),
                at_usec: entry.realtime_usec,
                count,
                cursor,
            });
        } else if message.id == SD_MESSAGE_UNIT_STARTED {
            let done = entry
                .get_str("JOB_RESULT")
                .is_none_or(|result| result == "done");
            let in_time = |pending: &Pending| {
                entry.realtime_usec <= pending.at_usec.saturating_add(RECOVERY_USEC)
            };
            if done && unit.pending.as_ref().is_some_and(in_time) {
                if let Some(mut pending) = unit.pending.take() {
                    pending.evidence.push(cursor);
                    decided.push((pending, true));
                }
            }
            unit.exit = None;
            unit.restart = None;
        } else if message.id == SD_MESSAGE_UNIT_FAILURE_RESULT {
            let Some(result) = entry.get_str("UNIT_RESULT") else {
                return decided;
            };
            if shutdown
                || REPORTED_ELSEWHERE.contains(&result)
                || IGNORED.contains(&message.unit.as_str())
                || unit::is_transient(&message.unit)
            {
                return decided;
            }
            decided.extend(unit.pending.take().map(|pending| (pending, false)));
            let same = |invocation: &String| *invocation == message.invocation;
            let exit = unit.exit.clone().filter(|exit| same(&exit.invocation));
            let restart = unit
                .restart
                .clone()
                .filter(|restart| same(&restart.invocation));
            unit.pending = Some(Pending {
                unit: message.unit.clone(),
                uid: message.uid,
                invocation: message.invocation.clone(),
                at_usec: entry.realtime_usec,
                boot_id: entry.get_str("_BOOT_ID").unwrap_or_default().to_owned(),
                result: result.to_owned(),
                exit_code: exit.as_ref().and_then(|exit| exit.code.clone()),
                exit_status: exit.as_ref().and_then(|exit| exit.status),
                restart_count: restart.as_ref().map_or(0, |restart| restart.count),
                evidence: exit
                    .map(|exit| exit.cursor)
                    .into_iter()
                    .chain(restart.map(|restart| restart.cursor))
                    .chain([cursor])
                    .collect(),
            });
        }
        decided
    }

    fn emit(&self, pending: Pending, recovered: bool) -> Option<DetectorOutput> {
        let user = self.manager == Manager::User;
        let owner = if user {
            owner::from_uid(pending.uid)
        } else {
            Owner::System
        };
        let event = pending
            .evidence
            .iter()
            .fold(Event::new(from_usec(pending.at_usec)), |event, cursor| {
                event.evidence(cursor.clone())
            })
            .boot_id(pending.boot_id.clone())
            .owner(owner)
            .severity(if recovered {
                Severity::Low
            } else {
                Severity::High
            })
            .dedup_key(format!(
                "{}:{}:{}",
                pending.boot_id, pending.unit, pending.invocation
            ))
            .details(Details::UnitFailure(UnitFailure {
                result: pending.result,
                exit_code: pending.exit_code,
                exit_status: pending.exit_status,
                restart_count: pending.restart_count,
                recovered,
                user_unit: user,
            }))
            .subject(Subject::Unit {
                name: pending.unit,
                user,
            });
        event
            .build(self.descriptor.id.clone())
            .ok()
            .map(|event| DetectorOutput::Emit(Box::new(event)))
    }
}
