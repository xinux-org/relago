
use serde::{Deserialize, Serialize};

use crate::ProblemKind;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Details {
    Coredump(Coredump),
}

impl Details {
    #[must_use]
    pub const fn kind(&self) -> ProblemKind {
        match self {
            Self::Coredump(_) => ProblemKind::Coredump,
        }
    }
}

// CRASH-1. Package and executable are in the `Subject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coredump {
    pub signal: Signal,
    // Top of the stack first.
    #[serde(default)]
    pub frames: Vec<Frame>,
    // `COREDUMP_COMM`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comm: Option<String>,
    // `COREDUMP_UNIT` or `COREDUMP_USER_UNIT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    // Whether systemd-coredump kept the core file.
    pub core_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signal {
    pub number: u32,
    // `SIGSEGV`, `SIGABRT`, …
    pub name: String,
}

// One stack frame: its function if symbolised, else only its module.
// Offsets change with every build and are never kept (ADR 0013 §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    #[serde(rename = "fn", default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    // Basename of the shared object or executable.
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
