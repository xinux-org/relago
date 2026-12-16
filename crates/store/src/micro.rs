// The micro report of a stored problem (ADR 0007 §2, `relago.micro/1`).

use std::fs;

use relago_proto::{Owner, Subject};
use serde_json::{json, Value};

use crate::Problem;

pub const HARD_LIMIT: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemInfo {
    pub os: String,
    pub nixos_version: Option<String>,
    pub kernel: String,
    pub arch: String,
}

impl SystemInfo {
    /// From `/etc/os-release` and `/proc`; fields that cannot be read are
    /// `unknown`.
    #[must_use]
    pub fn collect() -> Self {
        let os_release = fs::read_to_string("/etc/os-release").unwrap_or_default();
        let field = |name: &str| {
            os_release.lines().find_map(|line| {
                line.strip_prefix(name)?
                    .strip_prefix('=')
                    .map(|value| value.trim_matches('"').to_owned())
            })
        };
        Self {
            os: field("ID").unwrap_or_else(|| "unknown".to_owned()),
            nixos_version: field("VERSION_ID"),
            kernel: fs::read_to_string("/proc/sys/kernel/osrelease")
                .map_or_else(|_| "unknown".to_owned(), |kernel| kernel.trim().to_owned()),
            arch: std::env::consts::ARCH.to_owned(),
        }
    }
}

/// Who asked for the report to be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    Auto,
    Manual,
}

/// The micro report of `problem`.
#[must_use]
pub fn micro_report(
    problem: &Problem,
    system: &SystemInfo,
    mode: SendMode,
    report_id: &str,
    now_usec: u64,
) -> Value {
    json!({
        "schema": "relago.micro/1",
        "report_id": report_id,
        "created_at": now_usec,
        "client": {
            "version": env!("CARGO_PKG_VERSION"),
            "send_mode": match mode { SendMode::Auto => "auto", SendMode::Manual => "manual" },
        },
        "problem": {
            "fingerprint": problem.fingerprint,
            "kind": problem.kind,
            "detector": problem.detector,
            "severity": problem.severity,
            "owner": match problem.owner { Owner::User { .. } => "user", Owner::System => "system" },
            "occurrences": {
                "count": problem.count,
                "first_seen": problem.first_seen,
                "last_seen": problem.last_seen,
                "versions": problem.versions,
                "looping": problem.looping,
            },
            "subject": subject(&problem.subject),
        },
        "details": serde_json::to_value(&problem.details)
            .ok()
            .and_then(|details| details.as_object().and_then(|object| object.values().next().cloned()))
            .unwrap_or(Value::Null),
        "system": {
            "os": system.os,
            "nixos_version": system.nixos_version,
            "kernel": system.kernel,
            "arch": system.arch,
        },
        "journal": [],
    })
}

/// The subject without what identifies the machine: the store hash of an
/// executable, the directory of a program outside the store.
fn subject(subject: &Subject) -> Value {
    match subject {
        Subject::Exe { path, package } => json!({
            "type": "exe",
            "package": package,
            "exe": exe(path),
        }),
        Subject::Unit { name, user } => json!({ "type": "unit", "name": name, "user": user }),
        Subject::Kernel => json!({ "type": "kernel" }),
    }
}

/// `/nix/store/<hash>-firefox-131.0/bin/firefox` is `bin/firefox`; anything
/// else only its file name.
fn exe(path: &str) -> String {
    path.strip_prefix("/nix/store/")
        .and_then(|rest| rest.split_once('/'))
        .map_or_else(
            || path.rsplit('/').next().unwrap_or(path).to_owned(),
            |(_, inside)| inside.to_owned(),
        )
}

/// A random UUID (version 4) for `report_id`.
#[must_use]
pub fn report_id() -> String {
    let mut bytes: [u8; 16] = rand::random();
    if let Some(version) = bytes.get_mut(6) {
        *version = (*version & 0x0f) | 0x40;
    }
    if let Some(variant) = bytes.get_mut(8) {
        *variant = (*variant & 0x3f) | 0x80;
    }
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        hex.get(..8).unwrap_or_default(),
        hex.get(8..12).unwrap_or_default(),
        hex.get(12..16).unwrap_or_default(),
        hex.get(16..20).unwrap_or_default(),
        hex.get(20..).unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_the_store_hash() {
        assert_eq!(
            exe("/nix/store/w96falf7w0h3d2pj7vb5sx6jcjpdb4k7-hello-2.12/bin/hello"),
            "bin/hello"
        );
        assert_eq!(exe("/home/user1/bin/tool"), "tool");
    }

    #[test]
    fn report_ids_are_uuid_v4() {
        let id = report_id();
        assert_eq!(id.len(), 36);
        assert_eq!(id.get(14..15), Some("4"));
        assert_ne!(id, report_id());
    }
}
