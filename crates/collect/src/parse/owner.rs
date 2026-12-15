use relago_proto::Owner;

// systemd's range for regular users. Below are system users; above are
// `nobody` (65534) and `DynamicUser=` services (61184–65519)
const USERS: core::ops::RangeInclusive<u32> = 1000..=60000;

// Who owns a process run as `uid`.
#[must_use]
pub fn from_uid(uid: Option<u32>) -> Owner {
    match uid {
        Some(uid) if USERS.contains(&uid) => Owner::User { uid },
        _ => Owner::System,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_users_own_their_problems() {
        assert_eq!(from_uid(Some(1000)), Owner::User { uid: 1000 });
        assert_eq!(from_uid(Some(60000)), Owner::User { uid: 60000 });
        assert_eq!(from_uid(Some(0)), Owner::System);
        assert_eq!(from_uid(Some(990)), Owner::System);
        assert_eq!(from_uid(Some(61184)), Owner::System);
        assert_eq!(from_uid(Some(65534)), Owner::System);
        assert_eq!(from_uid(None), Owner::System);
    }
}
