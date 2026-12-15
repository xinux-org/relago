// Problem fingerprints 

use hmac::{Hmac, Mac};
use relago_proto::frames::normalise;
use relago_proto::{Details, Killer, Subject};
use serde_json::Value;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::parse::{nix, unit};
use crate::RawEvent;

pub const VERSION: &str = "fp_v1";

// How many top frames identify a crash 
const TOP_FRAMES: usize = 5;

#[must_use]
pub fn fingerprint(event: &RawEvent, secret: &[u8]) -> String {
    let kind = serde_json::to_value(event.kind).unwrap_or(Value::Null);
    let parts = [Value::from(VERSION), kind].into_iter().chain(
        identity_parts(event, secret)
            .into_iter()
            .map(|part| part.map_or(Value::Null, |part| part.nfc().collect::<String>().into())),
    );
    let canonical = Value::Array(parts.collect()).to_string();
    format!(
        "{VERSION}:{}",
        hex::encode(Sha256::digest(canonical.as_bytes()))
    )
}

fn identity_parts(event: &RawEvent, secret: &[u8]) -> Vec<Option<String>> {
    match &event.details {
        Details::Coredump(crash) => {
            let (exe, package) = match &event.subject {
                Subject::Exe { path, package } => (Some(path.as_str()), package.as_ref()),
                Subject::Unit { .. } | Subject::Kernel => (None, None),
            };
            let public = exe.is_some_and(|path| path.starts_with("/nix/store/"));
            let basename = exe.map(nix::basename).map(|name| {
                if public {
                    name.to_owned()
                } else {
                    private(secret, name)
                }
            });
            let frames = normalise(&crash.frames);
            [
                package.map(|package| package.name.clone()),
                basename,
                Some(crash.signal.name.clone()),
            ]
            .into_iter()
            .chain((0..TOP_FRAMES).map(|index| frames.get(index).cloned()))
            .collect()
        }
        Details::UnitFailure(failure) => {
            let name = match &event.subject {
                Subject::Unit { name, .. } => Some(unit::without_instance(name)),
                Subject::Exe { .. } | Subject::Kernel => None,
            };
            vec![
                Some(if failure.user_unit { "user" } else { "system" }.to_owned()),
                name,
                Some(failure.result.clone()),
                failure.exit_status.map(|status| status.to_string()),
            ]
        }
        Details::OomKill(kill) => {
            let unit = match &event.subject {
                Subject::Unit { name, .. } => Some(unit::without_instance(name)),
                Subject::Exe { .. } | Subject::Kernel => None,
            };
            vec![
                Some(
                    match kill.killer {
                        Killer::Oomd => "oomd",
                        Killer::Kernel => "kernel",
                    }
                    .to_owned(),
                ),
                kill.app_id.clone().or(unit),
                kill.constraint
                    .clone()
                    .filter(|_| kill.killer == Killer::Kernel),
            ]
        }
    }
}

// `priv:` and the first 16 hex digits of HMAC-SHA256(secret, value).
fn private(secret: &[u8], value: &str) -> String {
    let digest = <Hmac<Sha256> as Mac>::new_from_slice(secret).map_or_else(
        // HMAC takes keys of any length; this cannot fail.
        |_| String::new(),
        |mut mac| {
            mac.update(value.as_bytes());
            hex::encode(mac.finalize().into_bytes())
        },
    );
    format!("priv:{}", digest.get(..16).unwrap_or_default())
}
