use std::collections::BTreeMap;

use anyhow::{Context, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub cursor: String,
    pub realtime_usec: u64,
    pub fields: BTreeMap<String, Vec<u8>>,
}

impl Entry {
    pub fn from_fields(fields: impl IntoIterator<Item = (String, Vec<u8>)>) -> Result<Self> {
        let (address, data): (Vec<_>, Vec<_>) = fields
            .into_iter()
            .partition(|(name, _)| name.starts_with("__"));

        let address = |name: &str| {
            address
                .iter()
                .find(|(fl, _)| fl == name)
                .map(|(_, v)| v.as_slice())
                .with_context(|| format!("enty has no {name}"))
                .and_then(|v| {
                    std::str::from_utf8(v).with_context(|| format!("{name} is not UTF-8"))
                })
        };
        Ok(Self {
            cursor: address("__CURSOR")?.to_owned(),
            realtime_usec: address("__REALTIME_TIMESTAMP")?
                .parse()
                .context("__REALTIME_TIMESTAMP is not a number")?,
            fields: data.into_iter().rev().collect(),
        })
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.fields.get(name).map(Vec::as_slice)
    }

    #[must_use]
    pub fn get_str(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(|v| std::str::from_utf8(v).ok())
    }
}

#[cfg(test)]
mod tests {
    use core::option::Option::Some;

    use super::*;

    fn pair(name: &str, v: &str) -> (String, Vec<u8>) {
        (name.to_owned(), v.as_bytes().to_vec())
    }

    #[test]
    fn splits_address_fields_from_data() -> Result<()> {
        let entry = Entry::from_fields([
            pair("__CURSOR", "s=1;i=2"),
            pair("__REALTIME_TIMESTAMP", "1796970546000000"),
            pair("__MONOTONIC_TIMESTAMP", "42"),
            pair("MESSAGE", "messsage from journal"),
        ])?;

        assert_eq!(entry.cursor, "s=1;i=2");
        assert_eq!(entry.realtime_usec, 1_796_970_546_000_000);
        assert_eq!(entry.fields.keys().collect::<Vec<_>>(), ["MESSAGE"]);
        assert_eq!(entry.get_str("MESSAGE"), Some("messsage from journal"));
        Ok(())
    }
}
