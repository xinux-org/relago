use core::fmt;

use serde::{Deserialize, Serialize};

// A detector's ID, such as `CRASH-1` or `NIX-14b`/
// Upper-case letters, `-`, a number, and an optional lower-case letter. Not
// an enum, so adding a detector touches only its own module.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DetectorId(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidDetectorId(pub String);

impl fmt::Display for InvalidDetectorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a detector ID like CRASH-1", self.0)
    }
}

impl core::error::Error for InvalidDetectorId {}

impl DetectorId {
    pub fn new(id: impl Into<String>) -> Result<Self, InvalidDetectorId> {
        let id = id.into();
        if is_valid(&id) {
            Ok(Self(id))
        } else {
            Err(InvalidDetectorId(id))
        }
    }

    #[must_use]
    pub fn from_static(id: &'static str) -> Self {
        Self(id.to_owned())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_valid(id: &str) -> bool {
    let Some((prefix, rest)) = id.split_once('-') else {
        return false;
    };
    let number = rest
        .strip_suffix(|c: char| c.is_ascii_lowercase())
        .unwrap_or(rest);
    !prefix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_uppercase())
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
}

impl TryFrom<String> for DetectorId {
    type Error = InvalidDetectorId;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        Self::new(id)
    }
}

impl From<DetectorId> for String {
    fn from(id: DetectorId) -> Self {
        id.0
    }
}

impl fmt::Display for DetectorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_detector_ids() {
        let rejected: Vec<_> = ["CRASH-1", "SVC-2", "NIX-14b", "HW-10"]
            .into_iter()
            .filter(|id| DetectorId::new(*id).is_err())
            .collect();
        assert!(rejected.is_empty(), "rejected {rejected:?}");
    }

    #[test]
    fn rejects_other_strings() {
        let accepted: Vec<_> = [
            "",
            "CRASH",
            "CRASH-",
            "-1",
            "crash-1",
            "CRASH-1B",
            "CRASH-1bb",
            "CR ASH-1",
            "CRASH-x",
        ]
        .into_iter()
        .filter(|id| DetectorId::new(*id).is_ok())
        .collect();
        assert!(accepted.is_empty(), "accepted {accepted:?}");
    }

    #[test]
    fn deserialising_validates() {
        assert!(serde_json::from_str::<DetectorId>("\"MEM-2\"").is_ok());
        assert!(serde_json::from_str::<DetectorId>("\"mem2\"").is_err());
    }
}
