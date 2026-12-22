// The store as JSON files under one root directory
// Everything is in memory; `flush` writes what changed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use relago_collect::{event_usec, ProblemChange, RawEvent};
use relago_proto::{ProblemId, Subject};

use crate::fs::{create_dir, entries, is_tmp, sync_dir, write_atomic};
use crate::model::{Ignores, Limits, Occurrence, Problem, ProblemState, State, SCHEMA};
use crate::{ProblemStore, Recorded};

const PROBLEMS: &str = "problems";
const CORRUPT: &str = ".corrupt";
const PROBLEM_FILE: &str = "problem.json";
const STATE_FILE: &str = "state.json";
const IGNORES_FILE: &str = "ignores.json";
const EMPTY_FILES: &[&str] = &[IGNORES_FILE, "consent.json"];

pub struct JsonStore {
    root: PathBuf,
    limits: Limits,
    /// By fingerprint.
    problems: BTreeMap<String, Problem>,
    /// Changed since the last flush.
    dirty: BTreeSet<String>,
    /// Evicted since the last flush; their directories are removed.
    removed: BTreeSet<String>,
    state: State,
    state_dirty: bool,
    ignores: Ignores,
    ignores_dirty: bool,
}

impl JsonStore {
    pub fn open(root: &Path, limits: Limits, now_usec: u64) -> Result<(Self, Vec<String>)> {
        let mut notes = Vec::new();
        let problems_dir = root.join(PROBLEMS);
        create_dir(&problems_dir)
            .with_context(|| format!("could not create {}", problems_dir.display()))?;

        remove_tmp_files(root, &mut notes)?;
        let mut problems = BTreeMap::new();
        for dir in entries(&problems_dir)?
            .into_iter()
            .filter(|dir| dir.is_dir())
        {
            if dir.file_name().is_some_and(|name| name == CORRUPT) {
                continue;
            }
            let file = dir.join(PROBLEM_FILE);
            if !file.exists() {
                fs::remove_dir_all(&dir)?;
                notes.push(format!("removed incomplete {}", dir.display()));
                continue;
            }
            match read_problem(&file) {
                Ok(problem) => {
                    problems.insert(problem.fingerprint.clone(), problem);
                }
                Err(error) => {
                    let moved = quarantine(root, &file, &name(&dir), now_usec)?;
                    fs::remove_dir_all(&dir)?;
                    notes.push(format!(
                        "moved unreadable {} to {}: {error:#}",
                        file.display(),
                        moved.display()
                    ));
                }
            }
        }

        let state_file = root.join(STATE_FILE);
        let (state, state_dirty) = if state_file.exists() {
            match read_state(&state_file) {
                Ok(state) => (state, false),
                Err(error) => {
                    let moved = quarantine(root, &state_file, "state", now_usec)?;
                    notes.push(format!(
                        "moved unreadable {} to {}: {error:#}; starting from the journal's tail with a new machine secret",
                        state_file.display(),
                        moved.display()
                    ));
                    (State::fresh(), true)
                }
            }
        } else {
            (State::fresh(), true)
        };

        let mut store = Self {
            root: root.to_owned(),
            limits,
            problems,
            dirty: BTreeSet::new(),
            removed: BTreeSet::new(),
            state,
            state_dirty,
            ignores: Ignores::default(),
            ignores_dirty: false,
        };
        notes.extend(store.reload_ignores());
        notes.extend(
            store
                .retain(now_usec)
                .into_iter()
                .map(|fingerprint| format!("evicted {fingerprint}")),
        );
        Ok((store, notes))
    }

    pub fn reload_ignores(&mut self) -> Option<String> {
        let path = self.root.join(IGNORES_FILE);
        let read = || -> Result<Ignores> { Ok(serde_json::from_slice(&fs::read(&path)?)?) };
        match read() {
            Ok(ignores) => {
                self.ignores = ignores;
                None
            }
            Err(_) if !path.exists() => {
                self.ignores = Ignores::default();
                None
            }
            Err(error) => {
                self.ignores = Ignores::default();
                Some(format!(
                    "ignoring {}, which is unreadable: {error:#}",
                    path.display()
                ))
            }
        }
    }

    /// `problems/<fingerprint with ":" replaced by "_">`.
    fn dir(&self, fingerprint: &str) -> PathBuf {
        self.root.join(PROBLEMS).join(fingerprint.replace(':', "_"))
    }

    fn evict_all(&mut self, fingerprints: &[String]) {
        for fingerprint in fingerprints {
            self.evict(fingerprint);
        }
    }

    fn evict(&mut self, fingerprint: &str) {
        self.problems.remove(fingerprint);
        self.dirty.remove(fingerprint);
        self.removed.insert(fingerprint.to_owned());
    }

    /// Fingerprints in eviction order: oldest `last_seen` first.
    fn oldest_first(&self) -> Vec<String> {
        let mut by_age: Vec<(u64, &String)> = self
            .problems
            .iter()
            .map(|(fingerprint, problem)| (problem.last_seen, fingerprint))
            .collect();
        by_age.sort();
        by_age
            .into_iter()
            .map(|(_, fingerprint)| fingerprint.clone())
            .collect()
    }

    /// What the store's files take, as written.
    fn size(&self) -> u64 {
        let problems: usize = self
            .problems
            .values()
            .map(|problem| serde_json::to_vec_pretty(problem).map_or(0, |json| json.len()))
            .sum();
        let state = serde_json::to_vec_pretty(&self.state).map_or(0, |json| json.len());
        u64::try_from(problems.saturating_add(state)).unwrap_or(u64::MAX)
    }
}

impl ProblemStore for JsonStore {
    fn record(&mut self, fingerprint: &str, event: &RawEvent) -> Recorded {
        let at = event_usec(event.at);
        let version = match &event.subject {
            Subject::Exe {
                package: Some(package),
                ..
            } => Some(package.version.clone()),
            _ => None,
        };
        let occurrence = |id: u64| Occurrence {
            id,
            at,
            boot_id: event.boot_id.clone(),
            version: version.clone(),
            dedup_key: event.dedup_key.clone(),
            evidence: event.evidence.clone(),
            severity_hint: event.severity_hint,
            has_excerpt: false,
        };

        let Some(problem) = self.problems.get_mut(fingerprint) else {
            self.problems.insert(
                fingerprint.to_owned(),
                Problem {
                    schema: SCHEMA,
                    fingerprint: fingerprint.to_owned(),
                    kind: event.kind,
                    detector: event.detector.clone(),
                    severity: event.severity_hint,
                    owner: event.owner,
                    subject: event.subject.clone(),
                    state: ProblemState::New,
                    first_seen: at,
                    last_seen: at,
                    count: 1,
                    versions: version.clone().into_iter().collect(),
                    looping: false,
                    last_notified: None,
                    pending_delivery: false,
                    details: event.details.clone(),
                    occurrences: vec![occurrence(1)],
                    server_ref: None,
                    resolution: None,
                    sent: Vec::new(),
                },
            );
            self.removed.remove(fingerprint);
            self.dirty.insert(fingerprint.to_owned());
            return Recorded::New;
        };

        if problem
            .occurrences
            .iter()
            .any(|kept| kept.dedup_key == event.dedup_key)
        {
            return Recorded::Duplicate;
        }
        problem.count = problem.count.saturating_add(1);
        problem.occurrences.push(occurrence(problem.count));
        let excess = problem
            .occurrences
            .len()
            .saturating_sub(self.limits.occurrences);
        problem.occurrences.drain(..excess);
        problem.first_seen = problem.first_seen.min(at);
        if at >= problem.last_seen {
            problem.last_seen = at;
            problem.details = event.details.clone();
            problem.subject = event.subject.clone();
        }
        if let Some(version) = version.filter(|version| !problem.versions.contains(version)) {
            problem.versions.push(version);
        }
        problem.severity = problem.severity.max(event.severity_hint);
        if problem.state == ProblemState::Resolved {
            problem.state = ProblemState::New;
        }
        let count = problem.count;
        self.dirty.insert(fingerprint.to_owned());
        Recorded::Occurrence { count }
    }

    fn apply(&mut self, id: &ProblemId, change: &ProblemChange) -> Result<()> {
        let Some(problem) = self.problems.get_mut(&id.0) else {
            bail!("no problem {id}");
        };
        match change {
            ProblemChange::Severity(severity) => problem.severity = *severity,
            ProblemChange::Looping(looping) => problem.looping = *looping,
        }
        self.dirty.insert(id.0.clone());
        Ok(())
    }

    fn resolve(&mut self, id: &ProblemId) -> Result<()> {
        let Some(problem) = self.problems.get_mut(&id.0) else {
            bail!("no problem {id}");
        };
        problem.state = ProblemState::Resolved;
        self.dirty.insert(id.0.clone());
        Ok(())
    }

    fn mark(&mut self, id: &ProblemId, state: ProblemState, at: u64) -> Result<()> {
        let Some(problem) = self.problems.get_mut(&id.0) else {
            bail!("no problem {id}");
        };
        if state == ProblemState::Notified {
            problem.last_notified = Some(at);
            problem.pending_delivery = false;
            if problem.state == ProblemState::New {
                problem.state = state;
            }
        } else {
            problem.state = state;
        }
        self.dirty.insert(id.0.clone());
        Ok(())
    }

    fn mark_pending(&mut self, id: &ProblemId) -> Result<()> {
        let Some(problem) = self.problems.get_mut(&id.0) else {
            bail!("no problem {id}");
        };
        problem.pending_delivery = true;
        self.dirty.insert(id.0.clone());
        Ok(())
    }

    fn ignores_mut(&mut self) -> &mut Ignores {
        self.ignores_dirty = true;
        &mut self.ignores
    }

    fn problem(&self, id: &ProblemId) -> Option<&Problem> {
        self.problems.get(&id.0)
    }

    fn problems(&self) -> impl Iterator<Item = &Problem> {
        self.problems.values()
    }

    fn ignores(&self) -> &Ignores {
        &self.ignores
    }

    fn state(&self) -> &State {
        &self.state
    }

    fn state_mut(&mut self) -> &mut State {
        self.state_dirty = true;
        &mut self.state
    }

    fn retain(&mut self, now_usec: u64) -> Vec<String> {
        let mut evicted: Vec<String> = self
            .problems
            .iter()
            .filter(|(_, problem)| {
                problem.last_seen.saturating_add(self.limits.max_age_usec) < now_usec
            })
            .map(|(fingerprint, _)| fingerprint.clone())
            .collect();
        self.evict_all(&evicted);

        let over = self.problems.len().saturating_sub(self.limits.problems);
        let oldest: Vec<String> = self.oldest_first().into_iter().take(over).collect();
        self.evict_all(&oldest);
        evicted.extend(oldest);

        for fingerprint in self.oldest_first() {
            if self.size() <= self.limits.bytes {
                break;
            }
            self.evict(&fingerprint);
            evicted.push(fingerprint);
        }
        evicted
    }

    fn flush(&mut self) -> Result<()> {
        if self.dirty.is_empty()
            && self.removed.is_empty()
            && !self.state_dirty
            && !self.ignores_dirty
        {
            return Ok(());
        }
        for fingerprint in self.dirty.clone() {
            let Some(problem) = self.problems.get(&fingerprint) else {
                continue;
            };
            let dir = self.dir(&fingerprint);
            create_dir(&dir).with_context(|| format!("could not create {}", dir.display()))?;
            let json = serde_json::to_vec_pretty(problem)?;
            write_atomic(&dir.join(PROBLEM_FILE), &json)
                .with_context(|| format!("could not write {}", dir.display()))?;
            self.dirty.remove(&fingerprint);
        }
        for fingerprint in self.removed.clone() {
            let dir = self.dir(&fingerprint);
            if dir.exists() {
                fs::remove_dir_all(&dir)
                    .with_context(|| format!("could not remove {}", dir.display()))?;
            }
            self.removed.remove(&fingerprint);
        }
        sync_dir(&self.root.join(PROBLEMS))?;
        if self.ignores_dirty {
            let ignores = Ignores {
                schema: SCHEMA,
                ..self.ignores.clone()
            };
            write_atomic(
                &self.root.join(IGNORES_FILE),
                &serde_json::to_vec_pretty(&ignores)?,
            )
            .context("could not write the ignores")?;
            self.ignores_dirty = false;
        }
        for name in EMPTY_FILES {
            let path = self.root.join(name);
            if !path.exists() {
                write_atomic(&path, format!("{{\"schema\": {SCHEMA}}}\n").as_bytes())?;
            }
        }
        write_atomic(
            &self.root.join(STATE_FILE),
            &serde_json::to_vec_pretty(&self.state)?,
        )
        .context("could not write the state")?;
        self.state_dirty = false;
        Ok(())
    }
}

pub fn read_problems(root: &Path) -> Result<Vec<Problem>> {
    Ok(entries(&root.join(PROBLEMS))?
        .into_iter()
        .filter_map(|dir| read_problem(&dir.join(PROBLEM_FILE)).ok())
        .collect())
}

// Removes everything the store keeps under `root`; returns what was removed.
//
// That is the problems, the state (journal cursor, detector state, machine
// secret) and the empty files. Other files in `root`, such as the config,
// stay. Run with the daemon stopped: it would write its own copy back.
pub fn clean(root: &Path) -> Result<Vec<PathBuf>> {
    let mut removed = Vec::new();
    let problems = root.join(PROBLEMS);
    if problems.exists() {
        fs::remove_dir_all(&problems)
            .with_context(|| format!("could not remove {}", problems.display()))?;
        removed.push(problems);
    }
    for name in std::iter::once(&STATE_FILE).chain(EMPTY_FILES) {
        let path = root.join(name);
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("could not remove {}", path.display()))?;
            removed.push(path);
        }
    }
    if !removed.is_empty() {
        sync_dir(root)?;
    }
    Ok(removed)
}

fn read_problem(path: &Path) -> Result<Problem> {
    let problem: Problem = serde_json::from_slice(&fs::read(path)?)?;
    if problem.schema != SCHEMA {
        bail!("schema {} is not {SCHEMA}", problem.schema);
    }
    Ok(problem)
}

fn read_state(path: &Path) -> Result<State> {
    let state: State = serde_json::from_slice(&fs::read(path)?)?;
    if state.schema != SCHEMA {
        bail!("schema {} is not {SCHEMA}", state.schema);
    }
    Ok(state)
}

/// Moves an unreadable file to `problems/.corrupt/<name>-<time>.json`.
fn quarantine(root: &Path, file: &Path, name: &str, now_usec: u64) -> Result<PathBuf> {
    let corrupt = root.join(PROBLEMS).join(CORRUPT);
    create_dir(&corrupt)?;
    let target = corrupt.join(format!("{name}-{now_usec}.json"));
    fs::rename(file, &target).with_context(|| format!("could not move {}", file.display()))?;
    Ok(target)
}

fn remove_tmp_files(root: &Path, notes: &mut Vec<String>) -> Result<()> {
    let problems = root.join(PROBLEMS);
    let dirs = std::iter::once(root.to_owned())
        .chain(entries(&problems)?.into_iter().filter(|path| path.is_dir()));
    for dir in dirs {
        for tmp in entries(&dir)?.into_iter().filter(|path| is_tmp(path)) {
            fs::remove_file(&tmp)?;
            notes.push(format!("removed {}", tmp.display()));
        }
    }
    Ok(())
}

fn name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}
