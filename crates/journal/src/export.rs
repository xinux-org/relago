// The journal export format, as written by `journalctl -o export`.
//
// Entries are separated by an empty line. A field is either `NAME=value\n`,
// or, when the value is not printable text, `NAME\n` followed by the value
// length as a little-endian `u64`, the value bytes and `\n`.
//
// Format: <https://systemd.io/JOURNAL_EXPORT_FORMATS/>

use anyhow::{Context, Result};

use crate::Entry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub value: Vec<u8>,
    pub binary: bool,
}

/// One entry exactly as exported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    pub fields: Vec<Field>,
}

impl Record {
    /// The value of the first field with this name, if it is UTF-8.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| std::str::from_utf8(&f.value).ok())
    }
}

impl TryFrom<&Record> for Entry {
    type Error = anyhow::Error;

    fn try_from(record: &Record) -> Result<Self> {
        Self::from_fields(
            record
                .fields
                .iter()
                .map(|field| (field.name.clone(), field.value.clone())),
        )
    }
}

/// Parses a whole export stream into entries, as a detector sees them.
pub fn entries(input: &[u8]) -> Result<Vec<Entry>> {
    parse(input)?.iter().map(Entry::try_from).collect()
}

/// Parses a whole export stream.
pub fn parse(input: &[u8]) -> Result<Vec<Record>> {
    let mut lines = lines(input).collect::<Result<Vec<_>>>()?;
    Ok(lines
        .split_mut(Option::is_none)
        .filter(|fields| !fields.is_empty())
        .map(|fields| Record {
            fields: fields.iter_mut().filter_map(Option::take).collect(),
        })
        .collect())
}

// The lines of `input`: a field, or `None` for the empty line that ends an
// entry. Stops after the first error.
fn lines(mut rest: &[u8]) -> impl Iterator<Item = Result<Option<Field>>> + '_ {
    std::iter::from_fn(move || {
        let line = match rest.split_first()? {
            (b'\n', tail) => Ok((None, tail)),
            _ => field(rest).map(|(field, tail)| (Some(field), tail)),
        };
        rest = line.as_ref().map_or(&[], |&(_, tail)| tail);
        Some(line.map(|(field, _)| field))
    })
}

// The field at the start of `input`, and the input after it.
fn field(input: &[u8]) -> Result<(Field, &[u8])> {
    let end = input
        .iter()
        .position(|&b| b == b'=' || b == b'\n')
        .context("field name is not terminated")?;
    let (name, rest) = input.split_at(end);
    let name = std::str::from_utf8(name)
        .context("field name is not UTF-8")?
        .to_owned();
    let (&separator, rest) = rest.split_first().context("field name is not terminated")?;
    let binary = separator == b'\n';
    let (value, rest) = if binary {
        binary_value(rest)
    } else {
        text_value(rest)
    }
    .with_context(|| format!("field {name}"))?;
    Ok((
        Field {
            name,
            value: value.to_vec(),
            binary,
        },
        rest,
    ))
}

// `value\n`: the value, and the input after the newline.
fn text_value(input: &[u8]) -> Result<(&[u8], &[u8])> {
    let len = input
        .iter()
        .position(|&b| b == b'\n')
        .context("value is not terminated")?;
    let (value, rest) = input.split_at(len);
    Ok((value, rest.get(1..).unwrap_or_default()))
}

// `<u64 LE length>value\n`: the value, and the input after the newline.
fn binary_value(input: &[u8]) -> Result<(&[u8], &[u8])> {
    let (len, rest) = input
        .split_first_chunk::<8>()
        .context("missing binary length")?;
    let len = usize::try_from(u64::from_le_bytes(*len)).context("length does not fit in memory")?;
    let (value, rest) = rest
        .split_at_checked(len)
        .context("binary value is truncated")?;
    let rest = rest
        .strip_prefix(b"\n")
        .context("binary value is not followed by a newline")?;
    Ok((value, rest))
}

// Writes entries back in the export format.
#[must_use]
pub fn write(entries: &[Record]) -> Vec<u8> {
    entries
        .iter()
        .flat_map(|entry| entry.fields.iter().map(encode).chain([b"\n".to_vec()]))
        .collect::<Vec<_>>()
        .concat()
}

// One field as `NAME=value\n`, or `NAME\n<u64 LE length>value\n` if binary.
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
