use serde::{Deserialize, Serialize};
use zbus::zvariant::Type;

#[derive(Clone, Debug, Serialize, Deserialize, Type, Default)]
pub struct Modal {
    pub unit: String,
    pub exe: String,
    pub message: String,
}
