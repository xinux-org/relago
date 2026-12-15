use core::fmt;

// Why an entry produced no event. Holds field names only, never values, so a
// skip can be counted or logged without leaking anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Skip {
    // The entry is not one this detector handles.
    NotMine,
    // A required field is absent.
    Missing(&'static str),
    // A field is present but malformed.
    Invalid(&'static str),
    // The detector did not set a required part of the event.
    Incomplete(&'static str),
    // The detector's rules exclude it, e.g. Relago's own crash.
    Rejected(&'static str),
}

impl fmt::Display for Skip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotMine => f.write_str("not handled by this detector"),
            Self::Missing(field) => write!(f, "{field} is missing"),
            Self::Invalid(field) => write!(f, "{field} is malformed"),
            Self::Incomplete(part) => write!(f, "event has no {part}"),
            Self::Rejected(rule) => write!(f, "rejected: {rule}"),
        }
    }
}
