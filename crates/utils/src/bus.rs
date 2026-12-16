use anyhow::bail;

pub const ENV: &str = "RELAGO_DBUS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bus {
    System,
    Session,
}

impl Bus {
    pub fn from_env() -> anyhow::Result<Self> {
        match std::env::var(ENV) {
            Err(std::env::VarError::NotPresent) => Ok(Self::System),
            Ok(value) => match value.as_str() {
                "" | "system" => Ok(Self::System),
                "session" => Ok(Self::Session),
                other => bail!("{ENV}={other}: expected `system` or `session`"),
            },
            Err(std::env::VarError::NotUnicode(_)) => bail!("{ENV} is not UTF-8"),
        }
    }
}

impl std::fmt::Display for Bus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::System => "system",
            Self::Session => "session",
        })
    }
}
