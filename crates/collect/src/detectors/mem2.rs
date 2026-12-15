// MEM-2: the kernel's OOM killer killed a process 

use std::time::Instant;

use relago_journal::Entry;
use relago_proto::{Details, DetectorId, Killer, OomKill, Owner, ProblemKind, Severity, Subject};
use serde::{Deserialize, Serialize};

use crate::event::{from_usec, to_usec};
use crate::ids::{MessageId, SD_MESSAGE_UNIT_OUT_OF_MEMORY};
use crate::parse::{oom, owner, unit};
use crate::{
    Ctx, Descriptor, Detector, DetectorInput, DetectorOutput, Event, Fields, Match, MatchGroup,
};

// How long a signal waits for its partner.
const PAIRING_USEC: u64 = 5_000_000;

pub struct Mem2 {
    descriptor: Descriptor,
}

#[must_use]
pub fn make() -> Box<dyn Detector> {
    let mut descriptor =
        Descriptor::new(DetectorId::from_static("MEM-2"), vec![ProblemKind::OomKill]);
    descriptor.journal = vec![
        Match::message_id(SD_MESSAGE_UNIT_OUT_OF_MEMORY).into(),
        MatchGroup::from(Match::new("_TRANSPORT", "kernel")),
    ];
    Box::new(Mem2 { descriptor })
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    kills: Vec<Kill>,
    units: Vec<UnitMessage>,
}

// What the kernel said about one killed process.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kill {
    pid: u32,
    at_usec: u64,
    boot_id: String,
    constraint: Option<String>,
    unit: Option<String>,
    task: Option<String>,
    uid: Option<u32>,
    anon_rss_kib: Option<u64>,
    evidence: Vec<String>,
}

// systemd's message about a unit that lost a process.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct UnitMessage {
    name: String,
    // The user manager's uid, for a user unit.
    user: Option<u32>,
    at_usec: u64,
    boot_id: String,
    cursor: String,
}

impl Detector for Mem2 {
    fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    fn on_input(&mut self, input: DetectorInput<'_>, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        let DetectorInput::Entry(entry) = input else {
            return Vec::new();
        };
        let Ok(mut state) = ctx.state::<State>() else {
            return Vec::new();
        };
        if !note(&mut state, entry) {
            return Vec::new();
        }
        let events = pair(&mut state, &self.descriptor.id);
        ctx.set_state(&state).ok();
        events
    }

    fn on_tick(&mut self, _now: Instant, ctx: &mut Ctx) -> Vec<DetectorOutput> {
        let Ok(mut state) = ctx.state::<State>() else {
            return Vec::new();
        };
        let now = to_usec(ctx.now());
        let expired = |at: u64| at.saturating_add(PAIRING_USEC) <= now;
        if !state.kills.iter().any(|kill| expired(kill.at_usec))
            && !state.units.iter().any(|unit| expired(unit.at_usec))
        {
            return Vec::new();
        }
        let (kills, kept): (Vec<_>, Vec<_>) = state
            .kills
            .into_iter()
            .partition(|kill| expired(kill.at_usec));
        state.kills = kept;
        let (units, kept): (Vec<_>, Vec<_>) = state
            .units
            .into_iter()
            .partition(|unit| expired(unit.at_usec));
        state.units = kept;
        ctx.set_state(&state).ok();
        kills
            .into_iter()
            .map(|kill| (Some(kill), None))
            .chain(units.into_iter().map(|unit| (None, Some(unit))))
            .filter_map(|(kill, unit)| emit(kill.as_ref(), unit.as_ref(), &self.descriptor.id))
            .collect()
    }
}

fn note(state: &mut State, entry: &Entry) -> bool {
    let Some(boot_id) = entry.get_str("_BOOT_ID").map(str::to_owned) else {
        return false;
    };
    let message = entry.get_str("MESSAGE").unwrap_or_default();
    let is_kernel = entry.get_str("_TRANSPORT") == Some("kernel");
    let id = entry.optional::<MessageId>("MESSAGE_ID").ok().flatten();

    if is_kernel {
        if let Some(summary) = oom::summary(message) {
            update_kill(state, summary.pid, entry, boot_id, |kill| {
                kill.unit = summary
                    .task_memcg
                    .as_deref()
                    .and_then(oom::unit_of)
                    .map(str::to_owned);
                kill.constraint = summary.constraint;
                kill.task = summary.task;
                kill.uid = summary.uid;
            });
            return true;
        }
        if let Some((pid, anon_rss_kib)) = oom::killed(message) {
            update_kill(state, pid, entry, boot_id, |kill| {
                kill.anon_rss_kib = anon_rss_kib;
            });
            return true;
        }
        return false;
    }
    if id != Some(SD_MESSAGE_UNIT_OUT_OF_MEMORY) {
        return false;
    }
    let (name, user) = match (entry.get_str("USER_UNIT"), entry.get_str("UNIT")) {
        (Some(name), _) => (name, entry.optional::<u32>("_UID").ok().flatten()),
        (None, Some(name)) => (name, None),
        (None, None) => return false,
    };
    state.units.push(UnitMessage {
        name: name.to_owned(),
        user,
        at_usec: entry.realtime_usec,
        boot_id,
        cursor: entry.cursor.clone(),
    });
    true
}

// Applies `update` to the kill record for `pid`, created at this entry if
// it is the first line about that process.
fn update_kill(
    state: &mut State,
    pid: u32,
    entry: &Entry,
    boot_id: String,
    update: impl FnOnce(&mut Kill),
) {
    if let Some(kill) = state.kills.iter_mut().find(|kill| kill.pid == pid) {
        kill.evidence.push(entry.cursor.clone());
        update(kill);
        return;
    }
    let mut kill = Kill {
        pid,
        at_usec: entry.realtime_usec,
        boot_id,
        constraint: None,
        unit: None,
        task: None,
        uid: None,
        anon_rss_kib: None,
        evidence: vec![entry.cursor.clone()],
    };
    update(&mut kill);
    state.kills.push(kill);
}

// Emits every unit message that has a kill in its unit, with that kill.
fn pair(state: &mut State, detector: &DetectorId) -> Vec<DetectorOutput> {
    let (paired, alone): (Vec<_>, Vec<_>) = std::mem::take(&mut state.units)
        .into_iter()
        .map(|unit| {
            let kill = state
                .kills
                .iter()
                .position(|kill| kill.unit.as_deref() == Some(unit.name.as_str()))
                .map(|index| state.kills.remove(index));
            (kill, unit)
        })
        .partition(|(kill, _)| kill.is_some());
    state.units = alone.into_iter().map(|(_, unit)| unit).collect();
    paired
        .into_iter()
        .filter_map(|(kill, unit)| emit(kill.as_ref(), Some(&unit), detector))
        .collect()
}

// One event from a kill, a unit message, or both.
fn emit(
    kill: Option<&Kill>,
    unit: Option<&UnitMessage>,
    detector: &DetectorId,
) -> Option<DetectorOutput> {
    let (at_usec, boot_id) = kill
        .map(|kill| (kill.at_usec, &kill.boot_id))
        .or_else(|| unit.map(|unit| (unit.at_usec, &unit.boot_id)))?;
    let name = unit
        .map(|unit| unit.name.clone())
        .or_else(|| kill.and_then(|kill| kill.unit.clone()));
    let owner = match (
        kill.and_then(|kill| kill.uid),
        unit.and_then(|unit| unit.user),
    ) {
        (Some(uid), _) | (None, Some(uid)) => owner::from_uid(Some(uid)),
        (None, None) => Owner::System,
    };
    let app_id = name.as_deref().and_then(unit::app_id);
    let constraint = kill.and_then(|kill| kill.constraint.clone());
    let dedup_key = match (kill, &name) {
        (Some(kill), _) => format!("{boot_id}:{}", kill.pid),
        (None, Some(name)) => format!("{boot_id}:{name}:{at_usec}"),
        (None, None) => return None,
    };
    let evidence = kill
        .map_or_else(Vec::new, |kill| kill.evidence.clone())
        .into_iter()
        .chain(unit.map(|unit| unit.cursor.clone()));

    let event = evidence
        .fold(Event::new(from_usec(at_usec)), Event::evidence)
        .boot_id(boot_id.clone())
        .owner(owner)
        .severity(match owner {
            Owner::User { .. } => Severity::Critical,
            Owner::System => Severity::High,
        })
        .dedup_key(dedup_key)
        .details(Details::OomKill(OomKill {
            killer: Killer::Kernel,
            app_id,
            constraint,
            anon_rss_kib: kill.and_then(|kill| kill.anon_rss_kib),
        }))
        .subject(name.map_or(Subject::Kernel, |name| Subject::Unit {
            name,
            user: unit.is_some_and(|unit| unit.user.is_some()),
        }));
    event
        .build(detector.clone())
        .ok()
        .map(|event| DetectorOutput::Emit(Box::new(event)))
}
