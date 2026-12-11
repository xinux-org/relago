// Consistent anonymisation of journal entries (RFC 0002 §6.1).
//
// Identifiers are learned from their own fields first (`_HOSTNAME`,
// `_MACHINE_ID`, `_BOOT_ID`, `__SEQNUM_ID`, the cursor, logind's `USER_ID`,
// `/home/<name>` paths), each gets a fixed fake value, and then every field
// value is rewritten. `MESSAGE_ID` and other constants are never learned, so
// they are left alone.

use std::collections::BTreeMap;
use std::fmt;

use relago_journal::export::{Field, Record};

// Hostnames that identify nobody; they are kept as they are.
const GENERIC_HOSTNAMES: &[&str] = &["localhost", "nixos", "xinux", "machine"];

// User names that identify nobody; extended with `--keep-user`.
const GENERIC_USERS: &[&str] = &["root", "nobody", "gdm", "sddm", "lightdm"];

// Fields removed from every entry: the core file itself and the crashed
// process's environment, which can hold tokens and passwords.
const DROPPED_FIELDS: &[&str] = &["COREDUMP", "COREDUMP_ENVIRON"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Hostname,
    MachineId,
    BootId,
    SeqnumId,
    User,
}

impl Kind {
    fn fake(self, n: usize) -> String {
        match self {
            Self::Hostname => format!("host-{n}"),
            Self::MachineId => format!("1{n:031x}"),
            Self::BootId => format!("2{n:031x}"),
            Self::SeqnumId => format!("3{n:031x}"),
            Self::User => format!("user{n}"),
        }
    }

    // Names and hostnames only match as whole words; IDs match anywhere.
    const fn bounded(self) -> bool {
        matches!(self, Self::Hostname | Self::User)
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Hostname => "hostname",
            Self::MachineId => "machine ID",
            Self::BootId => "boot ID",
            Self::SeqnumId => "sequence number ID",
            Self::User => "user name",
        })
    }
}

#[derive(Debug)]
struct Identifier {
    kind: Kind,
    original: String,
    fake: String,
}

// An identifier still present after scrubbing. Holds no original value, so
// it can be printed safely.
#[derive(Debug, PartialEq, Eq)]
pub struct Leak {
    pub entry: usize,
    pub field: String,
    pub kind: Kind,
}

impl fmt::Display for Leak {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "entry {}, field {}: {} left",
            self.entry, self.field, self.kind
        )
    }
}

#[derive(Debug, Default)]
pub struct Options {
    // User names to replace even where they cannot be detected.
    pub users: Vec<String>,
    // User names to keep, in addition to root, nobody and display managers.
    pub keep_users: Vec<String>,
    // Fields to remove, in addition to `COREDUMP` and `COREDUMP_ENVIRON`.
    pub drop: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Scrubber {
    ids: Vec<Identifier>,
    counts: BTreeMap<Kind, usize>,
    keep_users: Vec<String>,
    drop: Vec<String>,
}

impl Scrubber {
    #[must_use]
    pub fn new(options: Options) -> Self {
        let scrubber = Self {
            keep_users: options.keep_users,
            drop: DROPPED_FIELDS
                .iter()
                .map(|&f| f.to_owned())
                .chain(options.drop)
                .collect(),
            ..Self::default()
        };
        options.users.iter().fold(scrubber, |mut scrubber, user| {
            scrubber.add(Kind::User, user);
            scrubber
        })
    }

    // Learns identifiers from entries. Pass the entries of every input before
    // [`Self::scrub`], so all files share one mapping.
    pub fn learn<'a>(&mut self, entries: impl IntoIterator<Item = &'a Record>) {
        entries
            .into_iter()
            .flat_map(|entry| &entry.fields)
            .filter_map(|field| {
                std::str::from_utf8(&field.value)
                    .ok()
                    .map(|value| (field.name.as_str(), value))
            })
            .flat_map(|(name, value)| identifiers(name, value))
            .for_each(|(kind, original)| self.add(kind, original));
    }

    // Removes dropped fields and replaces every learned identifier.
    #[must_use]
    pub fn scrub(&self, entries: Vec<Record>) -> Vec<Record> {
        entries
            .into_iter()
            .map(|entry| Record {
                fields: entry
                    .fields
                    .into_iter()
                    .filter(|f| !self.drop.contains(&f.name))
                    .map(|f| Field {
                        value: self.replace(&f.value),
                        ..f
                    })
                    .collect(),
            })
            .collect()
    }

    // Looks for learned identifiers left in scrubbed entries. Stricter than
    // [`Self::scrub`]: `-` and `_` count as word boundaries here, so a name
    // inside `toshmat_backup` is reported even though it was not replaced.
    #[must_use]
    pub fn verify(&self, entries: &[Record]) -> Vec<Leak> {
        entries
            .iter()
            .enumerate()
            .flat_map(|(index, entry)| entry.fields.iter().map(move |field| (index, field)))
            .flat_map(|(index, field)| {
                self.ids
                    .iter()
                    .filter(|id| {
                        find(
                            &field.value,
                            &id.original,
                            id.kind.bounded(),
                            is_alphanumeric,
                        )
                    })
                    .map(move |id| Leak {
                        entry: index,
                        field: field.name.clone(),
                        kind: id.kind,
                    })
            })
            .collect()
    }

    // How many distinct identifiers of each kind were learned.
    #[must_use]
    pub const fn counts(&self) -> &BTreeMap<Kind, usize> {
        &self.counts
    }

    fn add(&mut self, kind: Kind, original: &str) {
        let skip = match kind {
            Kind::Hostname => GENERIC_HOSTNAMES
                .iter()
                .any(|h| h.eq_ignore_ascii_case(original)),
            Kind::User => {
                GENERIC_USERS.contains(&original) || self.keep_users.iter().any(|u| u == original)
            }
            Kind::MachineId | Kind::BootId | Kind::SeqnumId => !is_hex_id(original),
        };
        let known = self
            .ids
            .iter()
            .any(|id| id.kind == kind && id.original.eq_ignore_ascii_case(original));
        if original.is_empty() || skip || known {
            return;
        }

        let n = *self
            .counts
            .entry(kind)
            .and_modify(|n| *n = n.saturating_add(1))
            .or_insert(1);
        let fake = kind.fake(n);

        // 128-bit IDs also show up in UUID form, e.g. /proc/sys/kernel/random/boot_id.
        let uuid = uuid_form(original).zip(uuid_form(&fake));
        let pairs = uuid.into_iter().chain([(original.to_owned(), fake)]);
        self.ids.extend(pairs.map(|(original, fake)| Identifier {
            kind,
            original,
            fake,
        }));
        self.ids
            .sort_by_key(|id| std::cmp::Reverse(id.original.len()));
    }

    fn replace(&self, value: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(value.len());
        let mut previous = None;
        let mut rest = value;

        while let Some((&first, tail)) = rest.split_first() {
            let hit = self
                .ids
                .iter()
                .find(|id| matches_at(rest, previous, &id.original, id.kind.bounded(), is_word));
            if let Some(id) = hit {
                out.extend_from_slice(id.fake.as_bytes());
                previous = id.original.as_bytes().last().copied();
                rest = rest.get(id.original.len()..).unwrap_or_default();
            } else {
                out.push(first);
                previous = Some(first);
                rest = tail;
            }
        }
        out
    }
}

// The identifiers a field reveals: by its name, plus any `/home/<user>` in
// its value.
fn identifiers<'a>(name: &str, value: &'a str) -> Vec<(Kind, &'a str)> {
    let by_name = match name {
        "_HOSTNAME" | "COREDUMP_HOSTNAME" => vec![(Kind::Hostname, value)],
        "_MACHINE_ID" => vec![(Kind::MachineId, value)],
        "_BOOT_ID" => vec![(Kind::BootId, value)],
        "__SEQNUM_ID" => vec![(Kind::SeqnumId, value)],
        "__CURSOR" => value
            .split(';')
            .filter_map(|part| {
                part.strip_prefix("s=")
                    .map(|id| (Kind::SeqnumId, id))
                    .or_else(|| part.strip_prefix("b=").map(|id| (Kind::BootId, id)))
            })
            .collect(),
        // logind puts the user name, not the UID, in USER_ID.
        "USER_ID" => vec![(Kind::User, value)],
        _ => Vec::new(),
    };
    let home_users = value.match_indices("/home/").map(|(start, _)| {
        let rest = value
            .get(start.saturating_add("/home/".len())..)
            .unwrap_or_default();
        let len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
            .unwrap_or(rest.len());
        (Kind::User, rest.get(..len).unwrap_or_default())
    });
    by_name.into_iter().chain(home_users).collect()
}

const fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

const fn is_alphanumeric(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

// Whether `haystack` starts with `needle` (ASCII case-insensitive) and, if
// `bounded`, is not inside a longer word.
fn matches_at(
    haystack: &[u8],
    previous: Option<u8>,
    needle: &str,
    bounded: bool,
    word: fn(u8) -> bool,
) -> bool {
    let needle = needle.as_bytes();
    let starts_with = haystack
        .get(..needle.len())
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(needle));
    let next = haystack.get(needle.len()).copied();
    starts_with && (!bounded || !(previous.is_some_and(word) || next.is_some_and(word)))
}

fn find(haystack: &[u8], needle: &str, bounded: bool, word: fn(u8) -> bool) -> bool {
    (0..haystack.len()).any(|start| {
        let previous = start.checked_sub(1).and_then(|i| haystack.get(i)).copied();
        haystack
            .get(start..)
            .is_some_and(|rest| matches_at(rest, previous, needle, bounded, word))
    })
}

fn is_hex_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// `0123…` as `01234567-89ab-cdef-0123-456789abcdef`.
fn uuid_form(id: &str) -> Option<String> {
    Some(id).filter(|id| is_hex_id(id)).and_then(|id| {
        Some(format!(
            "{}-{}-{}-{}-{}",
            id.get(..8)?,
            id.get(8..12)?,
            id.get(12..16)?,
            id.get(16..20)?,
            id.get(20..)?
        ))
    })
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};
    use relago_journal::export::parse;

    use super::*;

    const MACHINE: &str = "4f1c7b9e2d3a4c5b8e6f7a8b9c0d1e2f";
    const BOOT: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
    const SEQNUM: &str = "0f0e0d0c0b0a09080706050403020100";
    const SD_MESSAGE_SESSION_START: &str = "8d45620c1a4348dbb17410da57c60c66";

    fn sample() -> String {
        format!(
            "__CURSOR=s={SEQNUM};i=1;b={BOOT};m=1;t=1;x=1\n\
                _HOSTNAME=alice-laptop\n\
                _MACHINE_ID={MACHINE}\n\
                _BOOT_ID={BOOT}\n\
                MESSAGE_ID={SD_MESSAGE_SESSION_START}\n\
                USER_ID=alice\n\
                MESSAGE=New session 3 of user alice.\n\
                \n\
                _HOSTNAME=alice-laptop\n\
                _BOOT_ID={BOOT}\n\
                COREDUMP_EXE=/home/bob/bin/tool\n\
                COREDUMP_ENVIRON=TOKEN=secret\n\
                MESSAGE=root ran malice on alice-laptop, boot {BOOT_UUID}\n\
                \n",
            BOOT_UUID = "a1b2c3d4-e5f6-0718-293a-4b5c6d7e8f90",
        )
    }

    fn scrubbed(input: &str, options: Options) -> Result<(Scrubber, Vec<Record>)> {
        let entries = parse(input.as_bytes())?;
        let mut scrubber = Scrubber::new(options);
        scrubber.learn(&entries);
        let out = scrubber.scrub(entries);
        Ok((scrubber, out))
    }

    fn field<'a>(entries: &'a [Record], index: usize, name: &str) -> Result<&'a str> {
        entries
            .get(index)
            .and_then(|e| e.get(name))
            .with_context(|| format!("no {name} in entry {index}"))
    }

    #[test]
    fn replaces_identifiers_consistently() -> Result<()> {
        let (_, out) = scrubbed(&sample(), Options::default())?;

        assert_eq!(field(&out, 0, "_HOSTNAME")?, "host-1");
        assert_eq!(field(&out, 1, "_HOSTNAME")?, "host-1");
        assert_eq!(
            field(&out, 0, "_MACHINE_ID")?,
            "10000000000000000000000000000001"
        );
        assert_eq!(
            field(&out, 0, "_BOOT_ID")?,
            "20000000000000000000000000000001"
        );
        assert_eq!(
            field(&out, 0, "__CURSOR")?,
            "s=30000000000000000000000000000001;i=1;b=20000000000000000000000000000001;m=1;t=1;x=1"
        );
        assert_eq!(field(&out, 0, "MESSAGE_ID")?, SD_MESSAGE_SESSION_START);
        Ok(())
    }

    #[test]
    fn replaces_user_names_as_whole_words() -> Result<()> {
        let (_, out) = scrubbed(&sample(), Options::default())?;

        assert_eq!(field(&out, 0, "USER_ID")?, "user1");
        assert_eq!(field(&out, 0, "MESSAGE")?, "New session 3 of user user1.");
        assert_eq!(field(&out, 1, "COREDUMP_EXE")?, "/home/user2/bin/tool");
        assert_eq!(
            field(&out, 1, "MESSAGE")?,
            "root ran malice on host-1, boot 20000000-0000-0000-0000-000000000001"
        );
        Ok(())
    }

    #[test]
    fn drops_environment() -> Result<()> {
        let (_, out) = scrubbed(&sample(), Options::default())?;
        assert!(field(&out, 1, "COREDUMP_ENVIRON").is_err());
        Ok(())
    }

    #[test]
    fn keeps_generic_names() -> Result<()> {
        let input = "_HOSTNAME=nixos\nUSER_ID=gdm\nMESSAGE=/etc/nixos for gdm\n\n";
        let (scrubber, out) = scrubbed(input, Options::default())?;
        assert_eq!(field(&out, 0, "MESSAGE")?, "/etc/nixos for gdm");
        assert!(scrubber.counts().is_empty());
        Ok(())
    }

    #[test]
    fn replaces_users_given_on_the_command_line() -> Result<()> {
        let options = Options {
            users: vec!["carol".to_owned()],
            ..Options::default()
        };
        let (_, out) = scrubbed("MESSAGE=carol logged in\n\n", options)?;
        assert_eq!(field(&out, 0, "MESSAGE")?, "user1 logged in");
        Ok(())
    }

    #[test]
    fn scrubs_binary_fields() -> Result<()> {
        let mut input = b"USER_ID=alice\n\nMESSAGE\n".to_vec();
        let value = b"hello alice\nbye";
        input.extend_from_slice(&(value.len() as u64).to_le_bytes());
        input.extend_from_slice(value);
        input.extend_from_slice(b"\n\n");

        let entries = parse(&input)?;
        let mut scrubber = Scrubber::new(Options::default());
        scrubber.learn(&entries);
        let out = scrubber.scrub(entries);
        assert_eq!(field(&out, 1, "MESSAGE")?, "hello user1\nbye");
        Ok(())
    }

    #[test]
    fn verify_passes_on_scrubbed_sample() -> Result<()> {
        let (scrubber, out) = scrubbed(&sample(), Options::default())?;
        assert_eq!(scrubber.verify(&out), vec![]);
        Ok(())
    }

    #[test]
    fn verify_reports_names_inside_identifiers() -> Result<()> {
        let input = "USER_ID=alice\nMESSAGE=restored alice_backup\n\n";
        let (scrubber, out) = scrubbed(input, Options::default())?;
        assert_eq!(
            scrubber.verify(&out),
            vec![Leak {
                entry: 0,
                field: "MESSAGE".to_owned(),
                kind: Kind::User,
            }]
        );
        Ok(())
    }
}
