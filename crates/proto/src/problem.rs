use serde::{Deserialize, Serialize};

// How serious a problem. Ordered from least to most
// serious, so `severity >= Severity::High` means "notifies by default"
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Low,
    High,
    Critical,
}

// Who is owner of problem `user` or `system`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Owner {
    User { uid: u32 },
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    Coredump,
    UnitFailure,
    SessionCrash,
    OomKill,
    KernelPanic,
    KernelOops,
    GpuHang,
    HwError,
    FsError,
    LowSpace,
    UncleanShutdown,
    DiskHealth,
    ActivationFailure,
    UpgradeFailure,
    OlderGeneration,
}

// What a problem affects (RFC 0002 §3.3, ADR 0007 §2 `subject`). Variants for
// devices, mounts and generations come with their detectors.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Subject {
    // A program. `path` is the full executable path; the report builder
    // strips the store hash.
    Exe {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        package: Option<Package>,
    },
    // A systemd unit, of the system manager or (if `user`) a user manager.
    Unit {
        name: String,
        user: bool,
    },
    Kernel,
}

// A Nix package, from a `/nix/store/<hash>-<name>-<version>` path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub version: String,
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use serde_json::json;

    use super::*;

    #[test]
    fn severity_orders_by_seriousness() {
        assert!(Severity::Info < Severity::Low);
        assert!(Severity::Low < Severity::High);
        assert!(Severity::High < Severity::Critical);
    }

    #[test]
    fn names_match_the_micro_report() -> Result<()> {
        assert_eq!(serde_json::to_value(Severity::Critical)?, json!("critical"));
        assert_eq!(
            serde_json::to_value(ProblemKind::OomKill)?,
            json!("oom_kill")
        );
        assert_eq!(
            serde_json::to_value(Owner::System)?,
            json!({"type": "system"})
        );
        assert_eq!(
            serde_json::to_value(Owner::User { uid: 1000 })?,
            json!({"type": "user", "uid": 1000})
        );
        assert_eq!(
            serde_json::to_value(Subject::Exe {
                path: "/nix/store/abc-firefox-131.0/bin/firefox".to_owned(),
                package: Some(Package {
                    name: "firefox".to_owned(),
                    version: "131.0".to_owned(),
                }),
            })?,
            json!({
                "type": "exe",
                "path": "/nix/store/abc-firefox-131.0/bin/firefox",
                "package": { "name": "firefox", "version": "131.0" },
            })
        );
        assert_eq!(
            serde_json::to_value(Subject::Unit {
                name: "foo.service".to_owned(),
                user: false,
            })?,
            json!({ "type": "unit", "name": "foo.service", "user": false })
        );
        Ok(())
    }
}
