// What a detector records about a problem, one variant per kind (ADR 0007 §4,
// RFC 0002 §3.3). Only fields allowed in a micro report: there is no
// free-form map, and unknown fields are rejected, so a detector cannot leak
// an unexpected field. Variants for the other kinds come with their
// detectors.

use serde::{Deserialize, Serialize};

use crate::ProblemKind;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Details {
    Coredump(Coredump),
    OomKill(OomKill),
    UnitFailure(UnitFailure),
}

impl Details {
    #[must_use]
    pub const fn kind(&self) -> ProblemKind {
        match self {
            Self::Coredump(_) => ProblemKind::Coredump,
            Self::OomKill(_) => ProblemKind::OomKill,
            Self::UnitFailure(_) => ProblemKind::UnitFailure,
        }
    }
}

/// CRASH-1 (RFC 0002 §5). Package and executable are in the `Subject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coredump {
    pub signal: Signal,
    /// Top of the stack first.
    #[serde(default)]
    pub frames: Vec<Frame>,
    /// `COREDUMP_COMM`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comm: Option<String>,
    /// `COREDUMP_UNIT` or `COREDUMP_USER_UNIT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Whether systemd-coredump kept the core file.
    pub core_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signal {
    pub number: u32,
    /// `SIGSEGV`, `SIGABRT`, …
    pub name: String,
}

/// MEM-1 and MEM-2 (RFC 0002 §5). The unit or program is in the `Subject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OomKill {
    pub killer: Killer,
    /// From an app scope's name, `app-<launcher>-<app-id>-<random>.scope`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    /// The kernel's `CONSTRAINT_NONE`, `CONSTRAINT_MEMCG`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint: Option<String>,
    /// Anonymous memory of the killed process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anon_rss_kib: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Killer {
    Oomd,
    Kernel,
}

/// SVC-1 and SVC-2 (RFC 0002 §5). The unit is in the `Subject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitFailure {
    /// `UNIT_RESULT`: `exit-code`, `signal`, `timeout`, `start-limit-hit`, …
    pub result: String,
    /// `EXIT_CODE` of the main process: `exited`, `killed`, `dumped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<String>,
    /// `EXIT_STATUS`: the exit status, or the signal number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_status: Option<u32>,
    /// Automatic restarts so far (`N_RESTARTS`).
    pub restart_count: u32,
    /// Started again within 60 s of failing.
    pub recovered: bool,
    pub user_unit: bool,
}

/// One stack frame: its function if symbolised, else only its module.
/// Offsets change with every build and are never kept (ADR 0013 §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    #[serde(rename = "fn", default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// Basename of the shared object or executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use serde_json::json;

    use super::*;

    fn coredump() -> Coredump {
        Coredump {
            signal: Signal {
                number: 11,
                name: "SIGSEGV".to_owned(),
            },
            frames: vec![Frame {
                function: None,
                module: Some("libxul.so".to_owned()),
            }],
            comm: Some("firefox".to_owned()),
            unit: None,
            core_available: true,
        }
    }

    #[test]
    fn coredump_matches_the_micro_report() -> Result<()> {
        assert_eq!(
            serde_json::to_value(coredump())?,
            json!({
                "signal": { "number": 11, "name": "SIGSEGV" },
                "frames": [ { "module": "libxul.so" } ],
                "comm": "firefox",
                "core_available": true,
            })
        );
        assert_eq!(Details::Coredump(coredump()).kind(), ProblemKind::Coredump);
        Ok(())
    }

    #[test]
    fn rejects_unknown_fields() {
        let with_cmdline = json!({
            "signal": { "number": 11, "name": "SIGSEGV" },
            "core_available": false,
            "cmdline": "firefox --private",
        });
        assert!(serde_json::from_value::<Coredump>(with_cmdline).is_err());
    }
}
