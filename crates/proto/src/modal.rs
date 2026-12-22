use serde::{Deserialize, Serialize};
use zbus::zvariant::Type;

#[derive(Clone, Debug, Serialize, Deserialize, Type, Default)]
pub struct Modal {
    pub unit: String,
    pub exe: String,
    pub message: String,
    // The problem's fingerprint, which the agent confirms delivery with
    // empty for a reporter started by hand.
    pub fingerprint: String,
}
