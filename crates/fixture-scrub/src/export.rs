// The journal export format, as written by `journalctl -o export`.
//
// Entries are separated by an empty line. A field is either `NAME=value\n`,
// or, when the value is not printable text, `NAME\n` followed by the value
// length as a little-endian `u64`, the value bytes and `\n`.
//
// Format: <https://systemd.io/JOURNAL_EXPORT_FORMATS/>

use anyhow::{bail, Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub value: Vec<u8>,
    /// Written in the binary form; kept so output matches the input layout.
    pub binary: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub fields: Vec<Field>,
}

impl Entry {
    /// The value of the first field with this name, if it is UTF-8.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| std::str::from_utf8(&f.value).ok())
    }
}

/// Parses a whole export stream.
pub fn parse(input: &[u8]) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut current = Entry::default();
    let mut rest = input;

    while let Some((&first, tail)) = rest.split_first() {
        if first == b'\n' {
            // Empty line: end of entry.
            if !current.fields.is_empty() {
                entries.push(std::mem::take(&mut current));
            }
            rest = tail;
            continue;
        }

        let end = rest
            .iter()
            .position(|&b| b == b'=' || b == b'\n')
            .context("field name is not terminated")?;
        let (name, after_name) = rest.split_at(end);
        let name = std::str::from_utf8(name)
            .context("field name is not UTF-8")?
            .to_owned();
        let (&separator, after_separator) = after_name
            .split_first()
            .context("field name is not terminated")?;

        if separator == b'=' {
            let len = after_separator
                .iter()
                .position(|&b| b == b'\n')
                .with_context(|| format!("field {name} is not terminated"))?;
            let (value, after_value) = after_separator.split_at(len);
            current.fields.push(Field {
                name,
                value: value.to_vec(),
                binary: false,
            });
            rest = after_value.get(1..).unwrap_or_default();
        } else {
            let (len_bytes, after_len) = after_separator
                .split_first_chunk::<8>()
                .with_context(|| format!("field {name}: missing binary length"))?;
            let len = usize::try_from(u64::from_le_bytes(*len_bytes))
                .with_context(|| format!("field {name}: length does not fit in memory"))?;
            if after_len.len() <= len {
                bail!("field {name}: binary value is truncated");
            }
            let (value, after_value) = after_len.split_at(len);
            if after_value.first() != Some(&b'\n') {
                bail!("field {name}: binary value is not followed by a newline");
            }
            current.fields.push(Field {
                name,
                value: value.to_vec(),
                binary: true,
            });
            rest = after_value.get(1..).unwrap_or_default();
        }
    }

    if !current.fields.is_empty() {
        entries.push(current);
    }
    Ok(entries)
}

/// Writes entries back in the export format.
#[must_use]
pub fn write(entries: &[Entry]) -> Vec<u8> {
    entries
        .iter()
        .flat_map(|entry| entry.fields.iter().map(encode).chain([b"\n".to_vec()]))
        .collect::<Vec<_>>()
        .concat()
}

/// One field as `NAME=value\n`, or `NAME\n<u64 LE length>value\n` if binary.
fn encode(field: &Field) -> Vec<u8> {
    let separator = if field.binary {
        [b"\n".as_slice(), &(field.value.len() as u64).to_le_bytes()].concat()
    } else {
        b"=".to_vec()
    };
    [field.name.as_bytes(), &separator, &field.value, b"\n"].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binary_field(name: &str, value: &[u8]) -> Vec<u8> {
        let mut out = format!("{name}\n").into_bytes();
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
        out.extend_from_slice(value);
        out.push(b'\n');
        out
    }

    #[test]
    fn parses_text_and_binary_fields() -> Result<()> {
        let mut input = b"__CURSOR=s=1;i=2\n_HOSTNAME=laptop\n".to_vec();
        input.extend(binary_field("MESSAGE", b"line one\nline two"));
        input.extend_from_slice(b"\n_HOSTNAME=laptop\n\n");

        let entries = parse(&input)?;
        assert_eq!(entries.len(), 2);
        let first = entries.first().context("no first entry")?;
        assert_eq!(first.get("_HOSTNAME"), Some("laptop"));
        assert_eq!(first.get("MESSAGE"), Some("line one\nline two"));
        Ok(())
    }

    #[test]
    fn round_trips() -> Result<()> {
        let mut input = b"A=1\nB=two words\n".to_vec();
        input.extend(binary_field("C", b"\x00\x01\n"));
        input.extend_from_slice(b"\nA=2\n\n");

        assert_eq!(write(&parse(&input)?), input);
        Ok(())
    }

    #[test]
    fn accepts_missing_final_newline() -> Result<()> {
        let entries = parse(b"A=1\nB=2\n")?;
        assert_eq!(entries.len(), 1);
        Ok(())
    }

    #[test]
    fn rejects_truncated_binary_value() {
        let mut input = b"MESSAGE\n".to_vec();
        input.extend_from_slice(&100_u64.to_le_bytes());
        input.extend_from_slice(b"short\n");
        assert!(parse(&input).is_err());
    }
}
