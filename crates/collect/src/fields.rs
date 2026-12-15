// Typed access to journal fields, for detectors. Kept here rather than in
// `relago-journal`, which knows nothing about detectors or `Skip`.

use relago_journal::Entry;

use crate::ids::MessageId;
use crate::Skip;

pub trait FromField: Sized {
    fn from_field(value: &[u8]) -> Option<Self>;
}

impl FromField for String {
    fn from_field(value: &[u8]) -> Option<Self> {
        std::str::from_utf8(value).ok().map(str::to_owned)
    }
}

macro_rules! from_str_fields {
    ($($t:ty),*) => {$(
        impl FromField for $t {
            fn from_field(value: &[u8]) -> Option<Self> {
                std::str::from_utf8(value).ok()?.parse().ok()
            }
        }
    )*};
}

from_str_fields!(u32, u64, i32, i64, MessageId);

pub trait Fields {
    // The field read as `T`.
    fn field<T: FromField>(&self, name: &'static str) -> Result<T, Skip>;
    // The field read as `T`, or `None` if absent. Present but malformed is
    // still an error.
    fn optional<T: FromField>(&self, name: &'static str) -> Result<Option<T>, Skip>;
}

impl Fields for Entry {
    fn field<T: FromField>(&self, name: &'static str) -> Result<T, Skip> {
        self.optional(name)?.ok_or(Skip::Missing(name))
    }

    fn optional<T: FromField>(&self, name: &'static str) -> Result<Option<T>, Skip> {
        self.get(name)
            .map(|value| T::from_field(value).ok_or(Skip::Invalid(name)))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(fields: &[(&str, &str)]) -> Entry {
        Entry {
            fields: fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.as_bytes().to_vec()))
                .collect(),
            ..Entry::default()
        }
    }

    #[test]
    fn reads_typed_fields() {
        let entry = entry(&[("PID", "42"), ("COMM", "main"), ("BAD", "x")]);
        assert_eq!(entry.field::<u32>("PID"), Ok(42));
        assert_eq!(entry.field::<String>("COMM"), Ok("main".to_owned()));
        assert_eq!(entry.field::<u32>("NONE"), Err(Skip::Missing("NONE")));
        assert_eq!(entry.field::<u32>("BAD"), Err(Skip::Invalid("BAD")));
        assert_eq!(entry.optional::<u32>("NONE"), Ok(None));
        assert_eq!(entry.optional::<u32>("BAD"), Err(Skip::Invalid("BAD")));
    }
}
